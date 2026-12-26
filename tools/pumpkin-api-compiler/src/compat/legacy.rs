//! Compatibility imports are compiled together with the active Wasmtime bindings.
use super::{
    Route,
    services::{canonical, interface, interface_fn},
    types::{self, Definitions, Layout},
};
use crate::api::{Execution, Interface, Parameter, Value};
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::BTreeMap;
use wit_parser::{Handle, Resolve, Type, TypeDefKind, TypeOwner};

pub(super) fn binding(resolve: &Resolve, owner: &str) -> Result<String, String> {
    let i = interface(resolve, owner)?;
    let package = i.package.ok_or("missing binding package")?;
    let name = i.name.as_deref().ok_or("anonymous interface")?;
    let id = resolve.packages[package].interfaces[name];
    if !resolve.worlds.iter().any(|(_, w)| {
        w.name == "plugin"
            && w.imports.values().any(
                |item| matches!(item,wit_parser::WorldItem::Interface{id:import,..} if *import==id),
            )
    }) {
        return Err(format!("{owner} is not imported by the historical world"));
    }
    Ok(resolve.id_of_name(package, name))
}

pub(crate) fn emit(
    old: &Resolve,
    current: &Resolve,
    modules: &[Interface],
    routes: &[Route],
    bindings: &super::RustBindings,
    definitions: &mut Definitions,
) -> Result<TokenStream, String> {
    let mut markers = TokenStream::new();
    let mut groups = BTreeMap::<_, TokenStream>::new();
    for route in routes {
        bindings.check_migration(route)?;
        let Some(receiver) = &route.receiver else {
            continue;
        };
        let (owner, resource) = receiver
            .resource
            .split_once("/type:")
            .ok_or("missing resource")?;
        let handle = format_ident!(
            "{}{}",
            owner.rsplit('/').next().unwrap().to_upper_camel_case(),
            resource.to_upper_camel_case()
        );
        let source_name = binding(old, owner)?;
        let code = groups.entry(&receiver.resource).or_default();
        if code.is_empty() {
            if let Some(path) = &receiver.getter {
                let (provider, getter) = path.rsplit_once('/').ok_or("missing provider")?;
                let provider_name = binding(old, provider)?;
                let get = interface_fn(old, provider, getter)?;
                let ty = get.kind.resource().ok_or("missing getter receiver")?;
                let ty = types::wire(old, Type::Id(ty), &route.layout, definitions)?;

                markers.extend(quote! {
                    struct #handle;
                    impl FromResource for #handle {type Internal=Arc<pumpkin_core::server::Server>;}
                });
                code.extend(quote! {
                    let mut instance = manager::<#handle, #ty>(
                        linker, #provider_name, #getter, #source_name, #resource
                    )?;
                });
            } else {
                let ty = interface(old, owner)?.types[resource];
                let marker = types::wire(old, Type::Id(ty), &route.layout, definitions)?;
                markers.extend(quote!(type #handle=#marker;));
                code.extend(quote!(let mut instance=linker.instance(#source_name)?;));
            }
        }
        code.extend(method(
            old,
            current,
            modules,
            route,
            &handle,
            bindings,
            definitions,
        )?);
    }
    let groups = groups.into_values();
    Ok(quote! { #markers #(#groups)* })
}

fn method(
    old: &Resolve,
    current: &Resolve,
    modules: &[Interface],
    route: &Route,
    handle: &syn::Ident,
    bindings: &super::RustBindings,
    definitions: &mut Definitions,
) -> Result<TokenStream, String> {
    let (owner, legacy) = route.source.rsplit_once('/').ok_or("missing source")?;
    let source = interface_fn(old, owner, legacy)?;
    if route.adapter.is_some() || !route.resources.is_empty() {
        let call = if let Some(adapter) = &route.adapter {
            let adapter = syn::parse_str::<syn::Ident>(adapter).map_err(|e| e.to_string())?;
            quote!(super::migrations::#adapter)
        } else {
            let method = super::tracks::resource_method(old, route)?;
            quote!(PluginHostState::#method)
        };
        return typed_method(old, source, handle, call, route, bindings, definitions);
    }
    let (target, name) = route.target.rsplit_once('/').ok_or("missing target")?;
    let module_name = target.rsplit('/').next().unwrap();
    let module = format_ident!("{}", module_name.to_snake_case());
    let f = interface_fn(current, target, name)?;
    let resource = f
        .kind
        .resource()
        .map(|id| {
            current.types[id]
                .name
                .as_deref()
                .ok_or("missing resource name")
        })
        .transpose()?;
    let method = format_ident!("{}", f.item_name().to_snake_case());
    let host_prefix = heck::ToUpperCamelCase::to_upper_camel_case(resource.unwrap_or_default());
    if source.kind.is_async() {
        if !f.kind.is_async() {
            return Err(format!("{legacy}: expected an async service target"));
        }
        let host = format_ident!("Host{host_prefix}WithStore");
        let call = quote!(<HasSelf<PluginHostState> as crate::pumpkin::plugin::#module::#host<PluginHostState>>::#method);
        return typed_method(current, f, handle, call, route, bindings, definitions);
    }
    let Ok((_, op)) = crate::operations::operation(modules, &route.target) else {
        return Err(format!(
            "{} requires resolved Rust execution metadata",
            route.target
        ));
    };
    if op.execution == Execution::Sync {
        let host = format_ident!("Host{host_prefix}");
        let call = quote!(crate::pumpkin::plugin::#module::#host::#method);
        return typed_method(current, f, handle, call, route, bindings, definitions);
    }
    let mut types = wit_bindgen_core::Types::default();
    if f.params.iter().map(|p| p.ty).chain(f.result).any(|ty| {
        let info = types.type_info(current, &ty);
        info.has_own_handle || info.has_borrow_handle
    }) {
        return Err(format!(
            "{legacy}: blocking service handles require an explicit adapter"
        ));
    }
    let args = (1..source.params.len())
        .map(|i| format_ident!("arg_{i}"))
        .collect::<Vec<_>>();
    let types = f
        .params
        .iter()
        .take(args.len())
        .map(|p| wire_type(current, p.ty))
        .collect::<Result<Vec<_>, _>>()?;
    let values = args.iter().map(|a| quote!(#a)).collect::<Vec<_>>();
    let mut mapped = bindings.arguments(route, &values)?.into_iter();
    let mut inputs = Vec::new();
    for param in &op.params {
        inputs.push(match param {
            Parameter::Context { .. } => quote!(&snapshot.context()),
            Parameter::Guest(_, ty) => ty.convert(mapped.next().ok_or("missing service argument")?),
        });
    }
    if mapped.next().is_some() {
        return Err(format!("{legacy}: unexpected service argument"));
    }
    let params = quote!((handle,#(#args,)*):(Resource<#handle>,#(#types,)*));
    let registration = if op.execution == Execution::Blocking {
        let path = syn::parse_str::<syn::Path>(&op.path).map_err(|e| e.to_string())?;
        let mut call = quote!(#path(#(#inputs,)*));
        if op.host_result {
            call = quote!(#call.map_err(wasmtime::Error::msg)?);
        }
        let ret = op.result.rust(&module);
        let result = op.result.convert(quote!(value));
        let output = if op.result == Value::Unit {
            quote!(())
        } else {
            quote!((result,))
        };
        quote! {
            instance.func_wrap_async(#legacy,|caller,#params|{
                let work=service_snapshot(caller.data(),&handle);
                Box::new(async move {
                    let (snapshot,plugin)=work?;
                    run_service(plugin,move ||{
                        let value=#call;
                        let result:#ret=#result;
                        Ok(#output)
                    }).await?
                })
            })?;
        }
    } else {
        return Err(format!(
            "{legacy}: synchronous guests cannot call an async implementation"
        ));
    };
    Ok(registration)
}
pub(super) fn wire_type(resolve: &Resolve, ty: Type) -> Result<TokenStream, String> {
    let Type::Id(id) = ty else {
        return crate::rust_primitive(ty);
    };
    let def = &resolve.types[canonical(resolve, id)];
    if let (TypeOwner::Interface(owner), Some(name)) = (def.owner, &def.name) {
        let module = format_ident!(
            "{}",
            resolve.interfaces[owner]
                .name
                .as_ref()
                .ok_or("anonymous interface")?
                .to_snake_case()
        );
        let name = format_ident!("{}", name.to_upper_camel_case());
        return Ok(quote!(crate::pumpkin::plugin::#module::#name));
    }
    match &def.kind {
        TypeDefKind::Option(inner) => {
            let inner = wire_type(resolve, *inner)?;
            Ok(quote!(Option<#inner>))
        }
        TypeDefKind::List(inner) => {
            let inner = wire_type(resolve, *inner)?;
            Ok(quote!(Vec<#inner>))
        }
        TypeDefKind::Handle(Handle::Own(t) | Handle::Borrow(t)) => {
            let ty = wire_type(resolve, Type::Id(*t))?;
            Ok(quote!(wasmtime::component::Resource<#ty>))
        }
        TypeDefKind::Result(result) => {
            let ok = result_type(resolve, result.ok)?;
            let err = result_type(resolve, result.err)?;
            Ok(quote!(Result<#ok,#err>))
        }
        TypeDefKind::Tuple(tuple) => {
            let types = tuple
                .types
                .iter()
                .map(|ty| wire_type(resolve, *ty))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(quote!((#(#types,)*)))
        }
        _ => Err("unsupported anonymous historical type".into()),
    }
}

pub(super) fn result_type(resolve: &Resolve, ty: Option<Type>) -> Result<TokenStream, String> {
    ty.map(|t| wire_type(resolve, t))
        .unwrap_or_else(|| Ok(quote!(())))
}

// A rejected receiver still transfers all owned guest inputs. Never delete
// borrowed handles, and fail closed for containers with no cleanup strategy.
pub(super) fn discard(
    resolve: &Resolve,
    ty: Type,
    value: TokenStream,
    layout: &Layout,
    defs: &mut Definitions,
) -> Result<TokenStream, String> {
    release(resolve, ty, value, layout, defs, false)
}

// On an already rejected call the original error wins. A stub returning a guest
// error must still trap on an invalid transfer, after releasing the other inputs.
pub(super) fn release(
    resolve: &Resolve,
    ty: Type,
    value: TokenStream,
    layout: &Layout,
    defs: &mut Definitions,
    checked: bool,
) -> Result<TokenStream, String> {
    let Type::Id(id) = ty else {
        return Ok(TokenStream::new());
    };
    match &resolve.types[canonical(resolve, id)].kind {
        TypeDefKind::Handle(Handle::Own(_)) => Ok(if checked {
            quote!(released = released.and(state.drop(#value));)
        } else {
            quote!(state.discard(#value);)
        }),
        TypeDefKind::Record(record) => {
            let mut code = TokenStream::new();
            for field in &record.fields {
                let name = format_ident!("{}", field.name.to_snake_case());
                code.extend(release(
                    resolve,
                    field.ty,
                    quote!(#value.#name),
                    layout,
                    defs,
                    checked,
                )?);
            }
            Ok(code)
        }
        TypeDefKind::Tuple(tuple) => {
            let mut code = TokenStream::new();
            for (index, &ty) in tuple.types.iter().enumerate() {
                let index = syn::Index::from(index);
                code.extend(release(
                    resolve,
                    ty,
                    quote!(#value.#index),
                    layout,
                    defs,
                    checked,
                )?);
            }
            Ok(code)
        }
        TypeDefKind::Result(result) => {
            let mut arm = |ty: Option<Type>| {
                ty.map(|ty| release(resolve, ty, quote!(item), layout, defs, checked))
                    .transpose()
                    .map(Option::unwrap_or_default)
            };
            let ok = arm(result.ok)?;
            let err = arm(result.err)?;
            Ok(match (ok.is_empty(), err.is_empty()) {
                (true, true) => TokenStream::new(),
                (false, true) => quote!(if let Ok(item) = #value { #ok }),
                (true, false) => quote!(if let Err(item) = #value { #err }),
                (false, false) => {
                    quote!(match #value { Ok(item) => { #ok }, Err(item) => { #err } })
                }
            })
        }
        TypeDefKind::Variant(variant) => {
            let mut cases = Vec::new();
            for case in &variant.cases {
                let Some(payload) = case.ty else { continue };
                let code = release(resolve, payload, quote!(item), layout, defs, checked)?;
                if !code.is_empty() {
                    cases.push((format_ident!("{}", case.name.to_upper_camel_case()), code));
                }
            }
            if cases.is_empty() {
                return Ok(TokenStream::new());
            }
            let path = types::wire(resolve, ty, layout, defs)?;
            if let [(name, code)] = cases.as_slice()
                && variant.cases.len() > 1
            {
                return Ok(quote!(if let #path::#name(item) = #value { #code }));
            }
            let fallback = (cases.len() < variant.cases.len()).then(|| quote!(_ => {}));
            let arms = cases
                .iter()
                .map(|(name, code)| quote!(#path::#name(item) => {#code},));
            Ok(quote!(match #value {#(#arms)* #fallback}))
        }
        TypeDefKind::Option(t) | TypeDefKind::List(t) => {
            let code = release(resolve, *t, quote!(item), layout, defs, checked)?;
            if code.is_empty() {
                return Ok(code);
            }
            if matches!(
                resolve.types[canonical(resolve, id)].kind,
                TypeDefKind::Option(_)
            ) {
                Ok(quote!(
                    #[allow(clippy::possible_missing_else, reason = "Independent handle cleanups render on the same line")]
                    if let Some(item) = #value { #code }
                ))
            } else {
                Ok(quote!(for item in #value{#code}))
            }
        }
        _ if wit_bindgen_core::Types::default()
            .type_info(resolve, &ty)
            .has_own_handle =>
        {
            Err("unsupported ownership in legacy argument".into())
        }
        _ => Ok(TokenStream::new()),
    }
}

fn typed_method(
    resolve: &Resolve,
    f: &wit_parser::Function,
    handle: &syn::Ident,
    target: TokenStream,
    route: &Route,
    bindings: &super::RustBindings,
    defs: &mut Definitions,
) -> Result<TokenStream, String> {
    let mut args = Vec::new();
    let mut types = Vec::new();
    let mut cleanup = TokenStream::new();
    let (_, legacy) = route.source.rsplit_once('/').ok_or("missing source")?;
    // Custom adapters see the old record types. Forwarded services use the
    // current nominal types but lift only the original guest arguments.
    let historical = route.adapter.is_some() || !route.resources.is_empty();
    let current = Layout::default();
    let layout = if historical { &route.layout } else { &current };
    let count = route
        .args
        .iter()
        .filter(|a| matches!(a, super::Argument::Input(_)))
        .count();
    for (index, param) in f
        .params
        .iter()
        .skip(usize::from(historical))
        .take(count)
        .enumerate()
    {
        let arg = format_ident!("arg_{index}");
        types.push(types::wire(resolve, param.ty, layout, defs)?);
        cleanup.extend(discard(resolve, param.ty, quote!(#arg), layout, defs)?);
        args.push(arg);
    }
    let check = if f.kind.is_async() {
        quote!(accessor.with(|mut host| validate(host.get(), &handle)))
    } else {
        quote!(validate(state, &handle))
    };
    let check = if cleanup.is_empty() {
        quote!(#check?;)
    } else {
        let discard = if f.kind.is_async() {
            quote!(accessor.with(|mut host|{let state=host.get(); #cleanup});)
        } else {
            cleanup
        };
        quote!(if let Err(error)=#check { #discard return Err(error); })
    };
    let ret = if let Some(ty) = f.result {
        types::wire(resolve, ty, layout, defs)?
    } else {
        quote!(())
    };
    let params = quote!((handle,#(#args,)*):(Resource<#handle>,#(#types,)*));
    let inputs = args.iter().map(|arg| quote!(#arg)).collect::<Vec<_>>();
    let args = if route.adapter.is_some() {
        inputs
    } else {
        bindings.arguments(route, &inputs)?
    };
    let map = f.result.is_some().then(|| quote!(.map(single)));
    Ok(if f.kind.is_async() {
        quote! {
            instance.func_wrap_concurrent(#legacy,|accessor,#params|{
                Box::pin(async move {
                    #check
                    let result:wasmtime::Result<#ret>=#target(accessor,#(#args,)*).await;
                    result #map
                })
            })?;
        }
    } else {
        quote! {
            instance.func_wrap(#legacy,|mut caller,#params|{
                let state=caller.data_mut();
                #check
                let result:wasmtime::Result<#ret>=#target(state,#(#args,)*);
                result #map
            })?;
        }
    })
}
