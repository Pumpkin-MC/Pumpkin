//! Reuse wit-bindgen's world aliases so the SDK and the guest share resource types.
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use std::collections::{BTreeMap, BTreeSet};
use wit_parser::{Function, FunctionKind, Handle, Resolve, Type, TypeDefKind, WorldItem};

pub(crate) fn generate(
    package: &Resolve,
    modules: &[crate::api::Interface],
) -> Result<TokenStream, String> {
    let world = package
        .worlds
        .iter()
        .find_map(|(_, w)| (w.name == "plugin").then_some(w))
        .ok_or("missing plugin world")?;
    let mut imports = TokenStream::new();
    for item in world.imports.values() {
        let WorldItem::Interface { id, .. } = item else {
            continue;
        };
        let interface = &package.interfaces[*id];
        let module = format_ident!(
            "{}",
            interface
                .name
                .as_deref()
                .ok_or("anonymous import")?
                .to_snake_case()
        );
        // SDK facades expose declarations of the interface, excluding its 'use' dependencies.
        let types = interface.types.iter().filter_map(|(name, ty)| {
            if let TypeDefKind::Type(Type::Id(target)) = package.types[*ty].kind
                && package.types[target].owner != package.types[*ty].owner
            {
                return None;
            }
            Some(format_ident!("{}", name.to_upper_camel_case()))
        });
        let functions = interface
            .functions
            .values()
            .filter(|f| {
                matches!(
                    f.kind,
                    FunctionKind::Freestanding | FunctionKind::AsyncFreestanding
                )
            })
            .map(|f| crate::operations::wire_field(&f.name));
        let types = types.collect::<Vec<_>>();
        imports
            .extend(quote!((types #module) => { pub use $crate::host::#module::{#(#types),*}; };));
        let functions = functions.collect::<Vec<_>>();
        let reexports = (!functions.is_empty())
            .then(|| quote!(pub use $crate::host::#module::{#(#functions),*};));
        imports.extend(quote!((#module) => { sdk_exports!(types #module); #reexports };));
    }

    let mut types = wit_bindgen_core::Types::default();
    types.analyze(package);
    let mut methods = TokenStream::new();
    let mut interfaces = TokenStream::new();
    for item in world.exports.values() {
        match item {
            WorldItem::Function(f) => methods.extend(guest_method(package, &mut types, f, None)?),
            WorldItem::Interface { id, .. } => {
                let interface = &package.interfaces[*id];
                let module = format_ident!(
                    "{}",
                    interface
                        .name
                        .as_deref()
                        .ok_or("anonymous export")?
                        .to_snake_case()
                );
                let scope = quote!($crate::wit::exports::pumpkin::plugin::#module);
                let mut body = TokenStream::new();
                for f in interface.functions.values() {
                    body.extend(guest_method(package, &mut types, f, Some(&module))?);
                }
                interfaces.extend(quote! {
                    impl<P: Plugin> #scope::Guest for Component<P> { #body }
                });
            }
            WorldItem::Type { .. } => {}
        }
    }
    let inherent = inherent_methods_with_types(package, &mut types, modules)?;
    Ok(quote! {
        #inherent
        macro_rules! sdk_exports { #imports }
        macro_rules! sdk_guest_bindings { () => {
            impl<P: Plugin> $crate::wit::Guest for Component<P> { #methods }
            #interfaces
        }; }
    })
}

fn guest_method(
    package: &Resolve,
    type_info: &mut wit_bindgen_core::Types,
    f: &Function,
    module: Option<&syn::Ident>,
) -> Result<TokenStream, String> {
    if f.kind.resource().is_some() {
        return Err(format!("unsupported guest resource method {}", f.name));
    }
    let scope = match module {
        Some(module) => quote!($crate::wit::exports::pumpkin::plugin::#module),
        None => quote!($crate::wit),
    };
    let name = format_ident!("{}", f.name.to_snake_case());
    let args = (0..f.params.len())
        .map(|i| format_ident!("arg{i}"))
        .collect::<Vec<_>>();
    let params = f
        .params
        .iter()
        .map(|p| sdk_type(package, type_info, p.ty, &scope, false, None))
        .collect::<Result<Vec<_>, _>>()?;
    let result = f
        .result
        .map(|ty| sdk_type(package, type_info, ty, &scope, false, None))
        .transpose()?
        .map(|ty| quote!(-> #ty));
    let asynchronous = f.kind.is_async().then(|| quote!(async));
    let wait = f.kind.is_async().then(|| quote!(.await));
    Ok(quote! {
        #asynchronous fn #name(#(#args: #params),*) #result {
            dispatch!(#module #name(#(#args),*)) #wait
        }
    })
}

/// Only explicitly marked operations get a second Rust spelling. Use the linked
/// WIT import to keep argument ownership and async lowering aligned with bindgen.
#[cfg(test)]
pub(crate) fn inherent_methods(
    package: &Resolve,
    modules: &[crate::api::Interface],
) -> Result<TokenStream, String> {
    let mut types = wit_bindgen_core::Types::default();
    types.analyze(package);
    inherent_methods_with_types(package, &mut types, modules)
}

fn inherent_methods_with_types(
    package: &Resolve,
    type_info: &mut wit_bindgen_core::Types,
    modules: &[crate::api::Interface],
) -> Result<TokenStream, String> {
    let world = package
        .worlds
        .iter()
        .find_map(|(_, w)| (w.name == "plugin").then_some(w))
        .ok_or("missing plugin world")?;
    let mut names = BTreeSet::new();
    let mut implementations = BTreeMap::new();
    let mut imports = BTreeMap::new();
    for item in world.imports.values() {
        if let WorldItem::Interface { id, .. } = item {
            let interface = &package.interfaces[*id];
            imports.insert(
                interface.name.as_deref().ok_or("anonymous SDK import")?,
                interface,
            );
            for f in interface.functions.values() {
                if let Some(resource) = f.kind.resource() {
                    let name = if matches!(f.kind, FunctionKind::Constructor(_)) {
                        "new".into()
                    } else {
                        f.item_name().to_snake_case()
                    };
                    names.insert((resource, name));
                }
            }
        }
    }
    for module in modules {
        for op in &module.operations {
            let Some(method) = &op.sdk_method else {
                continue;
            };
            let interface = imports
                .get(module.name.as_str())
                .ok_or_else(|| format!("{}: missing SDK interface", op.path))?;
            let module_name = format_ident!("{}", module.name.to_snake_case());
            let scope = quote!(crate::host::#module_name);
            let target = crate::operations::wire_field(&op.name);
            let (key, call) = if let Some(resource) = &op.resource {
                let owner = format_ident!("{}", resource.to_upper_camel_case());
                (
                    format!("[static]{resource}.{}", op.name),
                    quote!(#scope::#owner::#target),
                )
            } else {
                (op.name.clone(), quote!(#scope::#target))
            };
            let f = interface
                .functions
                .get(&key)
                .ok_or_else(|| format!("{}: missing SDK import {key}", op.path))?;
            let Some((first, rest)) = f.params.split_first() else {
                return Err(format!("{key}: missing receiver"));
            };
            let Type::Id(handle) = first.ty else {
                return Err(format!("{key}: expected a resource receiver"));
            };
            let (resource, receiver) = match package.types[handle].kind {
                TypeDefKind::Handle(Handle::Borrow(id)) => (id, quote!(&self)),
                TypeDefKind::Handle(Handle::Own(id)) => (id, quote!(self)),
                _ => return Err(format!("{key}: expected a resource receiver")),
            };
            let resource = wit_bindgen_core::dealias(package, resource);
            let def = &package.types[resource];
            let wit_parser::TypeOwner::Interface(owner) = def.owner else {
                return Err(format!("{key}: expected an interface resource"));
            };
            let owner = &package.interfaces[owner];
            let ty = def.name.as_ref().ok_or("anonymous receiver")?;
            if matches!(
                method.as_str(),
                "handle" | "take_handle" | "from_handle" | "drop"
            ) || !names.insert((resource, method.clone()))
            {
                return Err(format!(
                    "{}: SDK method collision on {ty}::{method}",
                    op.path
                ));
            }
            let owner = format_ident!(
                "{}",
                owner
                    .name
                    .as_deref()
                    .ok_or("anonymous receiver interface")?
                    .to_snake_case()
            );
            let ty = format_ident!("{}", ty.to_upper_camel_case());
            let name = syn::parse_str::<syn::Ident>(method)
                .map_err(|_| format!("invalid SDK method {method}"))?;
            let args = rest
                .iter()
                .map(|p| {
                    let name = p.name.to_snake_case();
                    syn::parse_str::<syn::Ident>(&name).unwrap_or_else(|_| format_ident!("{name}_"))
                })
                .collect::<Vec<_>>();
            let types = rest
                .iter()
                .map(|p| {
                    sdk_type(
                        package,
                        type_info,
                        p.ty,
                        &scope,
                        !f.kind.is_async(),
                        Some(resource),
                    )
                })
                .collect::<Result<Vec<_>, _>>()?;
            let result = f
                .result
                .map(|ty| sdk_type(package, type_info, ty, &scope, false, Some(resource)))
                .transpose()?
                .map(|ty| quote!(-> #ty));
            let docs = op.docs.as_ref().map(|doc| quote!(#[doc=#doc]));
            let asynchronous = f.kind.is_async().then(|| quote!(async));
            let wait = f.kind.is_async().then(|| quote!(.await));
            let semicolon = f.result.is_none().then(|| quote!(;));
            let body = implementations
                .entry((owner, ty))
                .or_insert_with(TokenStream::new);
            body.extend(quote! {
                #docs
                #[inline]
                pub #asynchronous fn #name(#receiver, #(#args: #types),*) #result {
                    #call(self, #(#args),*) #wait #semicolon
                }
            });
        }
    }
    Ok(implementations
        .into_iter()
        .map(|((owner, ty), body)| quote! {
            #[allow(clippy::too_many_arguments, reason = "Forward the complete interface signature")]
            impl crate::host::#owner::#ty { #body }
        })
        .collect())
}

// Synchronous imports borrow top-level strings, slices and list-containing
// records. Async imports and export signatures use owned values.
fn sdk_type(
    package: &Resolve,
    type_info: &mut wit_bindgen_core::Types,
    ty: Type,
    scope: &TokenStream,
    borrow: bool,
    receiver: Option<wit_parser::TypeId>,
) -> Result<TokenStream, String> {
    let Type::Id(id) = ty else {
        if borrow && ty == Type::String {
            return Ok(quote!(&str));
        }
        return crate::rust_primitive(ty);
    };
    if receiver == Some(wit_bindgen_core::dealias(package, id)) {
        return Ok(quote!(Self));
    }
    let def = &package.types[id];
    if let Some(name) = &def.name {
        let ident = format_ident!("{}", name.to_upper_camel_case());
        if borrow {
            let info = type_info.type_info(package, &ty);
            if info.has_list && !info.has_own_handle {
                return Ok(quote!(&#scope::#ident));
            }
        }
        return Ok(quote!(#scope::#ident));
    }
    Ok(match &def.kind {
        TypeDefKind::Handle(Handle::Own(resource)) => sdk_type(
            package,
            type_info,
            Type::Id(*resource),
            scope,
            borrow,
            receiver,
        )?,
        TypeDefKind::Handle(Handle::Borrow(resource)) => {
            let inner = sdk_type(
                package,
                type_info,
                Type::Id(*resource),
                scope,
                borrow,
                receiver,
            )?;
            quote!(&#inner)
        }
        TypeDefKind::Option(t) => {
            let ty = sdk_type(package, type_info, *t, scope, borrow, receiver)?;
            quote!(::core::option::Option<#ty>)
        }
        TypeDefKind::List(t) => {
            let inner = sdk_type(package, type_info, *t, scope, false, receiver)?;
            if borrow && !type_info.type_info(package, t).has_own_handle {
                quote!(&[#inner])
            } else {
                quote!(::std::vec::Vec<#inner>)
            }
        }
        TypeDefKind::Tuple(t) => {
            let types = t
                .types
                .iter()
                .copied()
                .map(|ty| sdk_type(package, type_info, ty, scope, borrow, receiver))
                .collect::<Result<Vec<_>, _>>()?;
            quote!((#(#types,)*))
        }
        TypeDefKind::Result(result) => {
            let ok = result
                .ok
                .map(|ty| sdk_type(package, type_info, ty, scope, borrow, receiver))
                .transpose()?
                .unwrap_or_else(|| quote!(()));
            let err = result
                .err
                .map(|ty| sdk_type(package, type_info, ty, scope, borrow, receiver))
                .transpose()?
                .unwrap_or_else(|| quote!(()));
            quote!(::core::result::Result<#ok,#err>)
        }
        other => return Err(format!("unsupported SDK type {other:?}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::discover_with_resources;

    fn fixture(src: &str) -> Result<TokenStream, String> {
        let module = discover_with_resources(
            &[("objects", "actor")],
            "actions",
            &format!(r#"#[api(import = "objects")] pub type Actor=crate::Actor; {src}"#),
        )?;
        let mut package = Resolve::default();
        package
            .push_str(
                "sdk.wit",
                r#"
            package fixture:sdk;
            interface objects { resource actor { ping: func(); } }
            interface actions {
                use objects.{actor};
                read: async func(actor: borrow<actor>, key: string) -> option<u32>;
                send: func(actor: actor, text: string) -> result<u32,string>;
            }
            world plugin { import objects; import actions; }
        "#,
            )
            .map_err(|e| e.to_string())?;
        inherent_methods(&package, &[module])
    }

    #[test]
    fn freestanding_keyword_reexports_use_the_bindgen_name() -> Result<(), String> {
        let module = crate::api::discover("actions", "#[api] pub fn r#move() {}")?;
        let wit = crate::operations::wit(&module);
        let mut package = Resolve::default();
        package
            .push_str(
                "sdk.wit",
                &format!("package fixture:sdk; {wit} world plugin {{ import actions; }}"),
            )
            .map_err(|e| e.to_string())?;
        let sdk = generate(&package, &[module])?;
        let expected = quote!(pub use $crate::host::actions::{move_};);
        assert!(sdk.to_string().contains(&expected.to_string()), "{sdk}");
        Ok(())
    }

    #[test]
    fn methods_use_guest_ownership_and_names_only_when_requested() -> Result<(), String> {
        let src = r#"
            /// Reads one value.
            #[api(method)] pub async fn read(actor:&Actor,key:&str)->Option<u32>{}
            #[api(method="deliver")] pub fn send(actor:Actor,text:String)->Result<u32,String>{}
        "#;
        let methods = fixture(src)?;
        let file = syn::parse2::<syn::File>(methods).map_err(|e| e.to_string())?;
        let [syn::Item::Impl(block)] = file.items.as_slice() else {
            return Err("expected an inherent implementation".into());
        };
        let [syn::ImplItem::Fn(read), syn::ImplItem::Fn(send)] = block.items.as_slice() else {
            return Err("expected read and deliver".into());
        };
        assert_eq!(read.sig.ident, "read");
        assert!(matches!(
            read.sig.receiver().unwrap().kind,
            syn::ReceiverKind::Reference(..)
        ));
        assert!(read.attrs.iter().any(|a| a.path().is_ident("doc")));
        assert_eq!(send.sig.ident, "deliver");
        assert!(matches!(
            send.sig.receiver().unwrap().kind,
            syn::ReceiverKind::Value
        ));
        assert!(read.sig.asyncness.is_some());
        assert!(
            fixture(
                &src.replace("(method)", "")
                    .replace("(method=\"deliver\")", "")
            )?
            .is_empty()
        );
        Ok(())
    }

    #[test]
    fn invalid_receivers_and_colliding_rust_names_are_rejected() {
        for input in ["", "id:u32", "actor:Option<Actor>", "n:u32,actor:&Actor"] {
            let error = fixture(&format!("#[api(method)] pub fn read({input}){{}}")).unwrap_err();
            assert!(error.contains("first guest parameter"), "{error}");
        }
        for name in ["", "two-words", "self", "BadName"] {
            let error = fixture(&format!(
                r#"#[api(method="{name}")] pub fn read(actor:&Actor){{}}"#
            ))
            .unwrap_err();
            assert!(error.contains("snake_case"), "{error}");
        }
        for name in ["ping", "handle", "from_handle", "take_handle", "drop"] {
            let error = fixture(&format!(
                r#"#[api(method="{name}")] pub async fn read(actor:&Actor,key:&str)->Option<u32>{{}}"#
            ))
            .unwrap_err();
            assert!(error.contains("collision"), "{error}");
        }
        let error = fixture(
            r#"
            #[api(method)] pub async fn read(actor:&Actor,key:&str)->Option<u32>{}
            #[api(method="read")] pub fn send(actor:Actor,text:String)->Result<u32,String>{}
        "#,
        )
        .unwrap_err();
        assert!(error.contains("collision"), "{error}");
    }

    #[test]
    fn sync_methods_borrow_records_containing_lists() -> Result<(), String> {
        let module = discover_with_resources(
            &[("objects", "actor")],
            "actions",
            r#"
            #[api(import = "objects")] pub type Actor = crate::Actor;
            #[api] pub struct Payload { pub note: String }
            #[api(method)] pub fn send_payload(actor: &Actor, payload: Payload) {}
            #[api(method)] pub async fn send_async(actor: &Actor, payload: Payload) {}
        "#,
        )?;
        let mut package = Resolve::default();
        package
            .push_str(
                "sdk.wit",
                r#"
            package fixture:sdk;
            interface objects { resource actor; }
            interface actions {
                use objects.{actor};
                record payload { note: string }
                send-payload: func(actor: borrow<actor>, payload: payload);
                send-async: async func(actor: borrow<actor>, payload: payload);
            }
            world plugin { import objects; import actions; }
        "#,
            )
            .map_err(|e| e.to_string())?;
        let rendered = inherent_methods(&package, &[module])?.to_string();
        assert!(
            rendered.contains("payload : & crate :: host :: actions :: Payload"),
            "{rendered}"
        );
        assert!(
            rendered
                .contains("send_async (& self , payload : crate :: host :: actions :: Payload)"),
            "{rendered}"
        );
        Ok(())
    }
}
