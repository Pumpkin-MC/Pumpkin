//! Register only the imports declared by each historical world. Unchanged
//! interfaces can delegate their entire registration to current bindgen.
use super::{Argument, Route, RustBindings, schema::schema, services::interface_fn};
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use wit_parser::{Resolve, TypeDefKind, WorldItem};

pub(crate) fn imports(
    old: &Resolve,
    current: &Resolve,
    routes: &[Route],
    bindings: &RustBindings,
    defs: &mut super::types::Definitions,
) -> Result<TokenStream, String> {
    let before = schema(old)?;
    let after = schema(current)?;
    for route in routes {
        bindings.check_migration(route)?;
        if route.callback && !unchanged(route) {
            return Err(format!(
                "{}: callback adapters are not supported",
                route.source
            ));
        }
    }
    for (path, signature) in &after.operations {
        if signature.callback
            && !routes
                .iter()
                .any(|r| r.source == *path && r.callback_context.is_some())
            && before
                .operations
                .get(path)
                .is_none_or(|f| f.change(signature).is_some())
        {
            return Err(format!(
                "{path}: incompatible guest export requires a callback adapter"
            ));
        }
    }
    let world = old
        .worlds
        .iter()
        .find(|(_, w)| w.name == "plugin")
        .ok_or("missing historical plugin world")?
        .1;
    let mut code = TokenStream::new();
    for (key, item) in &world.imports {
        if matches!(item, WorldItem::Function(_)) {
            return Err(format!(
                "{}: root host imports require a world adapter",
                old.name_world_key(key)
            ));
        }
        let WorldItem::Interface { id, .. } = item else {
            continue;
        };
        let name = old.name_world_key(key);
        let Some(owner) = name.strip_prefix("pumpkin:plugin/") else {
            continue;
        };
        let short = owner.split('@').next().ok_or("missing interface name")?;
        let owner = format!("pumpkin:plugin/{short}");
        let module = format_ident!("{}", short.to_snake_case());
        let iface = &old.interfaces[*id];
        let next = super::services::interface(current, &owner).ok();
        let prefix = format!("{owner}/");
        let members = routes
            .iter()
            .filter(|route| route.source.starts_with(&prefix));
        // Reuse bindgen only when it cannot expose a newer member or bypass
        // a migration. Otherwise register exactly the historical surface.
        if let Some(next) = next
            && iface.functions.keys().eq(next.functions.keys())
            && iface.types.keys().eq(next.types.keys())
            && members.clone().all(unchanged)
            && members.clone().count() == iface.functions.len()
        {
            if !iface.functions.is_empty()
                || iface
                    .types
                    .values()
                    .any(|id| matches!(old.types[*id].kind, TypeDefKind::Resource))
            {
                code.extend(quote!{
                    crate::pumpkin::plugin::#module::add_to_linker_instance::<_,wasmtime::component::HasSelf<_>>(
                        &mut linker.instance(#name)?, |state| state
                    )?;
                });
            }
            continue;
        }
        let mut body = TokenStream::new();
        for (resource, id) in &iface.types {
            if !matches!(old.types[*id].kind, TypeDefKind::Resource) {
                continue;
            }
            let path = format!("{owner}/type:{resource}");
            if members.clone().any(|r| {
                r.receiver
                    .as_ref()
                    .is_some_and(|v| v.resource == path && v.getter.is_some())
            }) {
                continue;
            }
            if let Some(super::types::Historical::Marker(marker)) =
                routes.first().and_then(|route| route.layout.get(&path))
            {
                let marker = super::services::marker_path(marker)?;
                body.extend(quote! {
                    linker.instance(#name)?.resource(#resource,
                        wasmtime::component::ResourceType::host::<#marker>(),
                        |mut caller, rep| caller.data_mut().drop(
                            wasmtime::component::Resource::<#marker>::new_own(rep)
                        ))?;
                });
                continue;
            }
            if !next
                .and_then(|next| next.types.get(resource))
                .is_some_and(|id| matches!(current.types[*id].kind, TypeDefKind::Resource))
            {
                if let Some(stub) = members.clone().find(|r| r.retired_stub) {
                    // A stub never creates a handle, but the guest still imports its resource type.
                    let marker =
                        super::types::wire(old, wit_parser::Type::Id(*id), &stub.layout, defs)?;
                    body.extend(quote! {
                        linker.instance(#name)?.resource(#resource,
                            wasmtime::component::ResourceType::host::<#marker>(),
                            |_, _| wasmtime::bail!("unexpected stub resource"))?;
                    });
                    continue;
                }
                // A retired resource has no remaining methods to link.
                let prefix = format!("{owner}/[method]{resource}.");
                if before
                    .operations
                    .keys()
                    .any(|name| name.starts_with(&prefix))
                    && !members
                        .clone()
                        .any(|route| route.source.starts_with(&prefix))
                {
                    continue;
                }
                return Err(format!("{path}: missing retained resource"));
            }
            let marker = format_ident!("{}", resource.to_upper_camel_case());
            let host = format_ident!("Host{}", marker);
            body.extend(quote!{
                linker.instance(#name)?.resource(#resource,
                    wasmtime::component::ResourceType::host::<crate::pumpkin::plugin::#module::#marker>(),
                    |mut caller,rep| crate::pumpkin::plugin::#module::#host::drop(
                        caller.data_mut(),wasmtime::component::Resource::new_own(rep)
                    ))?;
            });
        }
        body.extend(wrappers(old, current, members, bindings, defs)?);
        if !body.is_empty() {
            // Keep temporary Wasmtime registration values on separate stack frames.
            let register = format_ident!("register_{}", module);
            code.extend(quote! {
                {
                    #[allow(clippy::type_complexity, reason = "WIT signatures determine the lifted argument tuples")]
                    fn #register(linker: &mut wasmtime::component::Linker<PluginHostState>) -> wasmtime::Result<()> {
                        #body
                        Ok(())
                    }
                    #register(linker)
                }?;
            });
        }
    }
    Ok(code)
}

pub(crate) fn resource_method(old: &Resolve, route: &Route) -> Result<syn::Ident, String> {
    let version =
        super::version_of(old, &route.source).ok_or("missing resource adapter version")?;
    Ok(format_ident!(
        "legacy_{}_{}",
        version.replace('.', "_"),
        route.source.to_snake_case()
    ))
}

pub(crate) fn unchanged(route: &Route) -> bool {
    !route.retired_stub
        && !route.discard_status
        && route.source == route.target
        && route.receiver.is_none()
        && route.resources.is_empty()
        && route.inputs.is_empty()
        && route.output.is_none()
        && route.adapter.is_none()
        && route.args.iter().all(|a| matches!(a, Argument::Input(_)))
}

fn wrappers<'a>(
    old: &Resolve,
    current: &Resolve,
    routes: impl IntoIterator<Item = &'a Route>,
    bindings: &RustBindings,
    defs: &mut super::types::Definitions,
) -> Result<TokenStream, String> {
    let mut code = TokenStream::new();
    for route in routes {
        if route.receiver.is_some() {
            continue;
        }
        if route.callback {
            return Err(format!(
                "{}: unsupported cross-version callback",
                route.source
            ));
        }
        let (owner, name) = route.source.rsplit_once('/').ok_or("missing source")?;
        let (target, method) = route.target.rsplit_once('/').ok_or("missing target")?;
        let f = interface_fn(old, owner, name)?;
        let instance = super::legacy::binding(old, owner)?;
        let module = format_ident!(
            "{}",
            target
                .rsplit('/')
                .next()
                .ok_or("missing target module")?
                .to_snake_case()
        );
        let params = (0..f.params.len())
            .map(|i| format_ident!("arg_{i}"))
            .collect::<Vec<_>>();
        let mut types = Vec::new();
        let mut inputs = Vec::new();
        for (index, (p, arg)) in f.params.iter().zip(&params).enumerate() {
            let ty = super::types::wire(old, p.ty, &route.layout, defs)?;
            let input = if let Some(c) = route.inputs.get(&index) {
                c.emit(quote!(#arg), bindings)?
            } else {
                quote!(#arg)
            };
            types.push(ty);
            inputs.push(input);
        }
        let args = bindings.arguments(route, &inputs)?;
        let ret = f
            .result
            .map(|t| super::types::wire(old, t, &route.layout, defs))
            .transpose()?;
        if route.retired_stub {
            let interface = owner.rsplit('/').next().ok_or("missing interface")?;
            let item = name.strip_prefix("[method]").unwrap_or(name);
            let reason = format!("{interface}.{item} not implemented");
            let response = if matches!(f.result, Some(wit_parser::Type::Id(id))
                if matches!(&old.types[id].kind,TypeDefKind::Result(r) if r.err == Some(wit_parser::Type::String)))
            {
                quote!(Ok((Err(#reason.into()),)))
            } else {
                quote!(Err(wasmtime::Error::msg(#reason)))
            };
            let result = ret.map(|t| quote!(#t,));
            let mut release = TokenStream::new();
            for (p, arg) in f.params.iter().zip(&params) {
                release.extend(super::legacy::release(
                    old,
                    p.ty,
                    quote!(#arg),
                    &route.layout,
                    defs,
                    true,
                )?);
            }
            let state = (!release.is_empty()).then(|| {
                quote! {
                    let state = caller.data_mut();
                    let mut released = Ok(());
                    #release
                    released?;
                }
            });
            code.extend(quote! {
                #[allow(unused_variables, unused_mut, reason = "Historical stubs consume only owned handles")]
                linker.instance(#instance)?.func_wrap(#name, |mut caller,(#(#params,)*):(#(#types,)*)| -> wasmtime::Result<(#result)> {
                    #state #response
                })?;
            });
            continue;
        }
        let map = if route.discard_status {
            Some(quote!(.map(drop)))
        } else if let Some(conv) = &route.output {
            let output = conv.emit(quote!(value), bindings)?;
            let ty = ret.as_ref().ok_or("missing historical return type")?;
            Some(quote!(.map(|value|{let result:#ty=#output;(result,)})))
        } else {
            f.result.is_some().then(|| quote!(.map(|value|(value,))))
        };
        let tuple = quote!((#(#params,)*):(#(#types,)*));
        let call = if !route.resources.is_empty() {
            let method = resource_method(old, route)?;
            if f.kind.is_async() {
                quote!(PluginHostState::#method(accessor,#(#args,)*).await)
            } else {
                quote!(PluginHostState::#method(caller.data_mut(),#(#args,)*))
            }
        } else if let Some(adapter) = &route.adapter {
            let path = bindings.adapter(&route.source, adapter)?;
            let ret = ret.unwrap_or_else(|| quote!(()));
            let mut validate = TokenStream::new();
            if matches!(
                f.kind,
                wit_parser::FunctionKind::Method(_) | wit_parser::FunctionKind::AsyncMethod(_)
            ) {
                let mut cleanup = TokenStream::new();
                for (p, arg) in f.params.iter().zip(&params).skip(1) {
                    cleanup.extend(super::legacy::discard(
                        old,
                        p.ty,
                        quote!(#arg),
                        &route.layout,
                        defs,
                    )?);
                }
                let check = if f.kind.is_async() {
                    if !cleanup.is_empty() {
                        cleanup =
                            quote!(accessor.with(|mut host|{let state=host.get(); #cleanup}););
                    }
                    quote!(accessor.with(|mut host| host.get().get(&arg_0).map(|_| ())))
                } else {
                    if !cleanup.is_empty() {
                        cleanup = quote!(let state=caller.data_mut(); #cleanup);
                    }
                    quote!(caller.data().get(&arg_0))
                };
                validate = if cleanup.is_empty() {
                    quote!(#check?;)
                } else {
                    quote!(if let Err(error)=#check { #cleanup return Err(error); })
                };
            }
            let call = if f.kind.is_async() {
                quote!(#path(accessor,#(#args,)*).await)
            } else {
                quote!(#path(caller.data_mut(),#(#args,)*))
            };
            quote!({#validate let result:wasmtime::Result<#ret>=#call; result})
        } else {
            super::legacy::binding(current, target)?;
            let target_fn = interface_fn(current, target, method)?;
            let resource = target_fn
                .kind
                .resource()
                .map(|id| {
                    current.types[id]
                        .name
                        .as_deref()
                        .ok_or("missing resource name")
                })
                .transpose()?;
            let suffix = if target_fn.kind.is_async() {
                "WithStore"
            } else {
                ""
            };
            let host = format_ident!(
                "Host{}{}",
                heck::ToUpperCamelCase::to_upper_camel_case(resource.unwrap_or_default()),
                suffix
            );
            let host = quote!(crate::pumpkin::plugin::#module::#host);

            let method = if matches!(target_fn.kind, wit_parser::FunctionKind::Constructor(_)) {
                format_ident!("new")
            } else {
                format_ident!("{}", target_fn.item_name().to_snake_case())
            };

            if f.kind.is_async() {
                quote!(<wasmtime::component::HasSelf<PluginHostState> as #host<PluginHostState>>::#method(accessor,#(#args,)*).await)
            } else {
                quote!(#host::#method(caller.data_mut(),#(#args,)*))
            }
        };
        let registration = if f.kind.is_async() {
            quote!(func_wrap_concurrent(#name,|accessor,#tuple|Box::pin(async move { #call #map })))
        } else {
            quote!(func_wrap(#name,|mut caller,#tuple| #call #map))
        };
        code.extend(quote!(linker.instance(#instance)?.#registration?;));
    }
    Ok(code)
}
