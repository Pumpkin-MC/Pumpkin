//! A callback may stop receiving an owned ambient service. All other guest
//! arguments and the result must keep their exact historical ABI.
use super::{Rules, schema::Signature, services::canonical};
use heck::ToSnakeCase;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;
use wit_parser::{Handle, Resolve, Type, TypeDefKind, TypeOwner, WorldItem};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Context {
    index: usize,
    marker: String,
}

fn export<'a>(resolve: &'a Resolve, path: &str) -> Result<&'a wit_parser::Function, String> {
    let (world, name) = path
        .split_once("/export/")
        .ok_or("expected a world export")?;
    let (pkg, world) = world.split_once("/world:").ok_or("expected a world")?;
    let id = resolve
        .packages
        .iter()
        .find_map(|(_, p)| {
            (format!("{}:{}", p.name.namespace, p.name.name) == pkg)
                .then(|| p.worlds.get(world))
                .flatten()
        })
        .ok_or("unknown callback world")?;
    match resolve.worlds[*id]
        .exports
        .get(&wit_parser::WorldKey::Name(name.into()))
    {
        Some(WorldItem::Function(f)) => Ok(f),
        _ => Err(format!("{path}: expected a callback function")),
    }
}

pub(super) fn validate(
    resolve: &Resolve,
    path: &str,
    param: &str,
    old: &Signature,
    new: &Signature,
    rules: &Rules,
) -> Result<Context, String> {
    let f = export(resolve, path)?;
    let index = f
        .params
        .iter()
        .position(|p| p.name == param)
        .ok_or("unknown callback parameter")?;
    if !old.callback
        || !old.same_kind(new)
        || old.result != new.result
        || old.params.len() != new.params.len() + 1
        || old.params[..index] != new.params[..index]
        || old.params[index + 1..] != new.params[index..]
    {
        return Err("only the declared context parameter may change".into());
    }
    let Type::Id(id) = f.params[index].ty else {
        return Err("expected an owned context resource".into());
    };
    let TypeDefKind::Handle(Handle::Own(resource)) = resolve.types[canonical(resolve, id)].kind
    else {
        return Err("expected an owned context resource".into());
    };
    let def = &resolve.types[canonical(resolve, resource)];
    let TypeOwner::Interface(owner) = def.owner else {
        return Err("unbound context resource".into());
    };
    let interface = &resolve.interfaces[owner];
    let pkg = &resolve.packages[interface.package.ok_or("unbound context interface")?].name;
    let key = format!(
        "{}:{}/{}/type:{}",
        pkg.namespace,
        pkg.name,
        interface
            .name
            .as_deref()
            .ok_or("unnamed context interface")?,
        def.name.as_deref().ok_or("unnamed context resource")?
    );
    let marker = rules
        .services
        .get(&key)
        .and_then(|s| s.legacy_marker.clone())
        .ok_or_else(|| format!("{key} requires a historical service marker"))?;
    Ok(Context { index, marker })
}

pub(crate) fn bindings(
    current: &Resolve,
    plans: &BTreeMap<String, Context>,
    tracks: &[&str],
) -> Result<TokenStream, String> {
    let mut fields = TokenStream::new();
    let mut load = TokenStream::new();
    let mut calls = TokenStream::new();
    let current_layout = super::types::Layout::default();
    let mut defs = super::types::Definitions::new();
    for (path, context) in plans {
        let f = export(current, path)?;
        let name = &f.name;
        let field = format_ident!("{}", name.to_snake_case());
        let params = f
            .params
            .iter()
            .map(|p| super::legacy::wire_type(current, p.ty))
            .collect::<Result<Vec<_>, _>>()?;
        let marker = syn::parse_str::<syn::Path>(&context.marker).map_err(|e| e.to_string())?;
        let mut old = params.clone();
        old.insert(
            context.index,
            quote!(wasmtime::component::Resource<#marker>),
        );
        let result = super::legacy::result_type(current, f.result)?;
        let output = f.result.map(|_| quote!(#result,));
        fields.extend(quote!(#field: Callback<(#(#params,)*),(#(#old,)*),(#output)>,));

        let args: Vec<_> = (0..params.len())
            .map(|i| format_ident!("arg_{i}"))
            .collect();
        let mut legacy_args = args.clone();
        legacy_args.insert(context.index, format_ident!("context"));
        let mut release = TokenStream::new();
        for (param, arg) in f.params.iter().zip(&args) {
            release.extend(super::legacy::discard(
                current,
                param.ty,
                quote!(#arg),
                &current_layout,
                &mut defs,
            )?);
        }
        let unpack = f.result.map(|_| quote!(.map(|(value,)| value)));
        let method = format_ident!("call_{field}");
        calls.extend(quote! {
            pub(super) async fn #method(
                &self,
                guest: &mut crate::concurrent_store::LegacyGuestScope<'_, PluginHostState>,
                context: Option<wasmtime::component::Resource<#marker>>,
                (#(#args,)*): (#(#params,)*),
            ) -> wasmtime::Result<#result> {
                match (&self.#field, context) {
                    (Callback::Current(func), None) => guest.call(*func, (#(#args,)*)).await,
                    (Callback::Legacy(func), Some(context)) => guest.call(*func, (#(#legacy_args,)*)).await,
                    (_, context) => {
                        guest.with(|mut store| {
                            let state = store.data_mut();
                            #release
                            if let Some(context) = context { state.discard(context); }
                        });
                        Err(wasmtime::Error::msg(concat!("Context does not match callback ABI for ", #name)))
                    }
                } #unpack
            }
        });
        let borrowed = f
            .params
            .iter()
            .map(|param| {
                let Type::Id(id) = param.ty else { return false };
                matches!(
                    current.types[canonical(current, id)].kind,
                    TypeDefKind::Handle(Handle::Borrow(_))
                )
            })
            .collect::<Vec<_>>();
        let mut old_borrowed = borrowed.clone();
        old_borrowed.insert(context.index, false);
        let asynchronous = f.kind.is_async();
        load.extend(quote!(#field: {
            let func=instance.get_func(&mut *store,#name).ok_or_else(||wasmtime::Error::msg(concat!("Missing callback ",#name)))?;
            let expected: &[bool]=if legacy { &[#(#old_borrowed),*] } else { &[#(#borrowed),*] };
            tracks::validate_callback(#name,&func.ty(&*store),#asynchronous,expected)?;
            if legacy {Callback::Legacy(func.typed(&*store)?)} else {Callback::Current(func.typed(&*store)?)}
        },));
    }
    if fields.is_empty() {
        return Ok(TokenStream::new());
    }
    Ok(quote! {
        #[allow(clippy::type_complexity, reason = "Typed callback signatures follow the two WIT contracts")]
        pub struct Callbacks {
            pub(super) legacy: bool,
            #fields
        }
        impl Callbacks {
            #calls
            pub(super) fn load(store:&mut wasmtime::Store<PluginHostState>, instance:&wasmtime::component::Instance,track:&str)->wasmtime::Result<Self>{
                let legacy=matches!(track,#(#tracks)|*);
                Ok(Self{legacy,#load})
            }
        }
    })
}

#[test]
fn typed_dispatch_inserts_context_and_releases_only_owned_arguments() -> Result<(), String> {
    let mut current = Resolve::default();
    current
        .push_str(
            "callback.wit",
            r"
        package fixture:callbacks@0.3.0;
        interface objects { resource item; }
        world plugin {
            import objects;
            use objects.{item};
            export check: async func(watched: borrow<item>, transferred: item) -> bool;
        }
    ",
        )
        .map_err(|error| error.to_string())?;
    let plans = BTreeMap::from([(
        "fixture:callbacks/world:plugin/export/check".into(),
        Context {
            index: 1,
            marker: "crate::host::OldContext".into(),
        },
    )]);
    let code = bindings(&current, &plans, &["0.2"])?;
    syn::parse2::<syn::File>(code.clone()).map_err(|error| error.to_string())?;
    let rust = code.to_string();
    assert!(rust.contains(&quote!(guest.call(*func, (arg_0, arg_1,))).to_string()));
    assert!(rust.contains(&quote!(guest.call(*func, (arg_0, context, arg_1,))).to_string()));
    assert!(rust.contains(&quote!(state.discard(arg_1);).to_string()));
    assert!(!rust.contains(&quote!(state.discard(arg_0);).to_string()));
    Ok(())
}
