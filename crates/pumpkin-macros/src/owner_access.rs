use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Expr, FnArg, ImplItem, ItemImpl, Pat, Token, Type, parse_quote, punctuated::Punctuated};

pub fn expand(mut item: ItemImpl) -> TokenStream {
    for member in &mut item.items {
        let ImplItem::Fn(method) = member else {
            continue;
        };
        let skip = method.sig.ident == "drop"
            || method
                .attrs
                .iter()
                .any(|attr| attr.path().is_ident("owner_unchecked"));
        method
            .attrs
            .retain(|attr| !attr.path().is_ident("owner_unchecked"));
        if skip {
            continue;
        }
        let identity = method
            .attrs
            .iter()
            .any(|attr| attr.path().is_ident("owner_identity"));
        method
            .attrs
            .retain(|attr| !attr.path().is_ident("owner_identity"));
        let mut owners = Vec::new();
        let accessor = !method
            .sig
            .inputs
            .iter()
            .any(|arg| matches!(arg, FnArg::Receiver(_)));
        for argument in &method.sig.inputs {
            let FnArg::Typed(argument) = argument else {
                continue;
            };
            let (Pat::Ident(name), Type::Path(ty)) = (argument.pat.as_ref(), argument.ty.as_ref())
            else {
                continue;
            };
            if ty
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "Resource")
            {
                let name = &name.ident;
                owners.push(quote! { resource_owner(&#name) });
            }
        }
        if let Err(error) = position_owners(method, &mut owners) {
            return error.into_compile_error();
        }
        if owners.is_empty() {
            continue;
        }
        let names: Vec<_> = (0..owners.len())
            .map(|index| format_ident!("__pumpkin_owner_{index}"))
            .collect();
        let guards: Vec<_> = (0..owners.len())
            .map(|index| format_ident!("_pumpkin_access_{index}"))
            .collect();
        let body = &method.block.stmts;
        let enter = quote! { #(let #guards = crate::ownership::enter(#names.as_ref())?;)* };
        let parent = quote! { None #(.or_else(|| #names.clone()))* };
        method.block = if identity {
            if accessor || method.sig.asyncness.is_some() {
                return syn::Error::new_spanned(
                    &method.sig,
                    "identity conversions must be synchronous",
                )
                .into_compile_error();
            }
            parse_quote!({
                #(#[allow(clippy::used_underscore_binding, reason = "host resources are checked even when unused")] let #names = self.#owners?;)*
                crate::ownership::with_identity(#parent, || { #(#body)* })
            })
        } else if accessor {
            parse_quote!({
                #(#[allow(clippy::used_underscore_binding, reason = "host resources are checked even when unused")] let #names = accessor.with(|mut host| host.get().#owners)?;)*
                crate::ownership::with_accessor(accessor, #parent, Box::pin(async move { #enter #(#body)* })).await
            })
        } else if method.sig.asyncness.is_some() {
            parse_quote!({
                let __pumpkin_region = self.active_region_context();
                #(#[allow(clippy::used_underscore_binding, reason = "host resources are checked even when unused")] let #names = self.#owners?;)*
                pumpkin_scheduler::RegionContext::scope_optional(__pumpkin_region,
                    crate::ownership::scope(#parent, Box::pin(async move { #enter #(#body)* }))
                ).await
            })
        } else {
            parse_quote!({
                let __pumpkin_region = self.active_region_context();
                #(#[allow(clippy::used_underscore_binding, reason = "host resources are checked even when unused")] let #names = self.#owners?;)*
                pumpkin_scheduler::RegionContext::with_optional(__pumpkin_region, || {
                    crate::ownership::with_parent(#parent, || { #enter #(#body)* })
                })
            })
        };
    }
    quote! { #item }
}

fn position_owners(method: &mut syn::ImplItemFn, owners: &mut Vec<TokenStream>) -> syn::Result<()> {
    let mut error = None;
    method.attrs.retain(|attr| {
        let helper = if attr.path().is_ident("owner_at") {
            quote! { owner_at }
        } else if attr.path().is_ident("owner_chunk") {
            quote! { owner_chunk }
        } else if attr.path().is_ident("owner_block_update") {
            quote! { owner_block_update }
        } else if attr.path().is_ident("owner_area") {
            quote! { owner_area }
        } else {
            return true;
        };
        match attr.parse_args_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            Ok(args) => {
                let mut args = args.iter();
                if let Some(world) = args.next() {
                    owners.push(quote! { #helper(&#world, #(#args),*) });
                } else {
                    error = Some(syn::Error::new_spanned(
                        attr,
                        "expected a world resource and a position or bounds",
                    ));
                }
            }
            Err(err) => error = Some(err),
        }
        false
    });
    if let Some(error) = error {
        return Err(error);
    }
    Ok(())
}
