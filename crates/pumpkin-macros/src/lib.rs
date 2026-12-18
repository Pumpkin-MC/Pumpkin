#![allow(clippy::unwrap_used, clippy::expect_used)]

use heck::ToShoutySnakeCase;
use proc_macro::TokenStream;
use proc_macro_error2::{abort, abort_call_site};
use quote::{format_ident, quote, quote_spanned};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{self, Attribute, DeriveInput, Token, parse_quote};
use syn::{Block as SynBlock, Expr, Field, Fields, ItemStruct, Stmt, parse_macro_input};

/// Default maximum number of items allowed when reading a `Vec` field without an explicit
/// `#[serial(max_items = ...)]` bound.
const DEFAULT_MAX_VEC_ITEMS: u32 = 65536;

/// Default maximum length allowed when reading a string or bytes field without an explicit
/// `#[serial(max_length = ...)]` bound.
const DEFAULT_MAX_STRING_LEN: u32 = 32767;

/// Parsed `#[serial(...)]` attributes for a field or enum.
struct SerialAttrs {
    is_big_endian: bool,
    no_prefix: bool,
    u32_prefix: bool,
    is_varint: bool,
    max_items: Option<syn::Expr>,
    max_length: Option<syn::Expr>,
}

/// Derives the `Payload` trait for an event struct, enabling it to be used in the plugin system.
///
/// # Arguments
/// - `item` – The input `TokenStream` representing the struct to derive `Event` for.
#[proc_macro_derive(Event)]
pub fn event(item: TokenStream) -> TokenStream {
    let ast = parse_macro_input!(item as DeriveInput);
    let name = &ast.ident;
    let (impl_generics, ty_generics, where_clause) = ast.generics.split_for_impl();

    quote! {
        impl #impl_generics crate::plugin::Payload for #name #ty_generics #where_clause {
            fn get_name_static() -> &'static str {
                stringify!(#name)
            }

            fn get_name(&self) -> &'static str {
                stringify!(#name)
            }

            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }
    }
    .into()
}

/// Marks a struct as cancellable by adding a `cancelled: bool` field and
/// implementing the `Cancellable` trait.
///
/// # Arguments
/// - `_args` – `TokenStream` of arguments passed to the attribute (unused).
/// - `input` – The input `TokenStream` representing the struct to modify.
#[proc_macro_attribute]
pub fn cancellable(_args: TokenStream, input: TokenStream) -> TokenStream {
    let mut item_struct = parse_macro_input!(input as ItemStruct);
    let name = &item_struct.ident;
    let (impl_generics, ty_generics, where_clause) = item_struct.generics.split_for_impl();

    match &mut item_struct.fields {
        Fields::Named(fields) => {
            if fields
                .named
                .iter()
                .any(|f| f.ident.as_ref().is_some_and(|i| i == "cancelled"))
            {
                abort!(fields.span(), "Struct already has a `cancelled` field");
            }

            let field: Field = parse_quote! {
                pub cancelled: bool
            };
            fields.named.push(field);
        }
        _ => abort!(
            item_struct.span(),
            "#[cancellable] can only be used on structs with named fields"
        ),
    }

    quote! {
        #item_struct

        impl #impl_generics crate::plugin::Cancellable for #name #ty_generics #where_clause {
            fn cancelled(&self) -> bool {
                self.cancelled
            }

            fn set_cancelled(&mut self, cancelled: bool) {
                self.cancelled = cancelled;
            }
        }
    }
    .into()
}

/// Sends a cancellable event through the plugin manager.
///
/// # Syntax
/// ```ignore
/// send_cancellable! {{
///     <server_expr>;
///     <event_expr>;
///     'after: { <after_stmts> }
///     'cancelled: { <cancelled_stmts> }
/// }}
/// ```
#[proc_macro]
pub fn send_cancellable(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as SynBlock);

    let mut stmts_iter = input.stmts.into_iter();

    let Some(Stmt::Expr(server_stmt, _)) = stmts_iter.next() else {
        abort_call_site!("expected server expression as first statement")
    };

    let Some(Stmt::Expr(event_stmt, _)) = stmts_iter.next() else {
        abort_call_site!("expected event expression as second statement")
    };

    let event_expr = if let Expr::Reference(syn::ExprReference {
        expr,
        mutability: Some(_),
        ..
    }) = event_stmt
    {
        *expr
    } else {
        event_stmt
    };

    let mut after_block = None;
    let mut cancelled_block = None;

    for stmt in stmts_iter {
        if let Stmt::Expr(Expr::Block(b), _) = stmt
            && let Some(ref label) = b.label
        {
            if label.name.ident == "after" {
                after_block = Some(b.block);
            } else if label.name.ident == "cancelled" {
                cancelled_block = Some(b.block);
            }
        }
    }

    let execution = match (after_block, cancelled_block) {
        (Some(after), Some(cancelled)) => quote! {
            if !is_cancelled {
                #after
            } else {
                #cancelled
            }
        },
        (Some(after), None) => quote! {
            if !is_cancelled {
                #after
            }
        },
        (None, Some(cancelled)) => quote! {
            if is_cancelled {
                #cancelled
            }
        },
        (None, None) => quote! {},
    };

    let expanded = quote! {
        {
            let mut event = #event_expr;
            let server_ref: &std::sync::Arc<crate::server::Server> = {
                use std::borrow::Borrow;
                (#server_stmt).borrow()
            };
            event = server_ref.plugin_manager.fire(server_ref, event).await;

            let is_cancelled = {
                use crate::plugin::Cancellable;
                event.cancelled()
            };

            #execution
        }
    };

    expanded.into()
}

#[proc_macro]
pub fn send_cancellable_blocking(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as SynBlock);

    let mut stmts_iter = input.stmts.into_iter();

    let Some(Stmt::Expr(server_stmt, _)) = stmts_iter.next() else {
        abort_call_site!("expected server expression as first statement")
    };

    let Some(Stmt::Expr(event_stmt, _)) = stmts_iter.next() else {
        abort_call_site!("expected event expression as second statement")
    };

    let event_expr = if let Expr::Reference(syn::ExprReference {
        expr,
        mutability: Some(_),
        ..
    }) = event_stmt
    {
        *expr
    } else {
        event_stmt
    };

    let mut after_block = None;
    let mut cancelled_block = None;

    for stmt in stmts_iter {
        if let Stmt::Expr(Expr::Block(b), _) = stmt
            && let Some(ref label) = b.label
        {
            if label.name.ident == "after" {
                after_block = Some(b.block);
            } else if label.name.ident == "cancelled" {
                cancelled_block = Some(b.block);
            }
        }
    }

    let execution = match (after_block, cancelled_block) {
        (Some(after), Some(cancelled)) => quote! {
            if !is_cancelled {
                #after
            } else {
                #cancelled
            }
        },
        (Some(after), None) => quote! {
            if !is_cancelled {
                #after
            }
        },
        (None, Some(cancelled)) => quote! {
            if is_cancelled {
                #cancelled
            }
        },
        (None, None) => quote! {},
    };

    let expanded = quote! {
        {
            let mut event = #event_expr;
            let server_ref: &std::sync::Arc<crate::server::Server> = {
                use std::borrow::Borrow;
                (#server_stmt).borrow()
            };
            event = server_ref.plugin_manager.fire_blocking(server_ref, event);

            let is_cancelled = {
                use crate::plugin::Cancellable;
                event.cancelled()
            };

            #execution
        }
    };

    expanded.into()
}

/// Attaches a fixed packet ID to a struct implementing `Packet`.
///
/// # Arguments
/// - `args` – The `TokenStream` representing the packet ID expression.
/// - `item` – The input `TokenStream` representing the struct to implement `Packet` for.
#[proc_macro_attribute]
pub fn packet(args: TokenStream, item: TokenStream) -> TokenStream {
    let packet_id_expr = parse_macro_input!(args as Expr);
    let ast = parse_macro_input!(item as DeriveInput);

    let name = &ast.ident;
    let (impl_generics, ty_generics, where_clause) = ast.generics.split_for_impl();

    quote! {
        #ast
        impl #impl_generics crate::packet::Packet for #name #ty_generics #where_clause {
            const PACKET_ID: i32 = #packet_id_expr;
        }
    }
    .into()
}

/// Attaches a multi-version packet ID to a struct implementing `MultiVersionJavaPacket`.
///
/// # Arguments
/// - `args` – The `TokenStream` representing the packet ID expression.
/// - `item` – The input `TokenStream` representing the struct to implement the trait for.
#[proc_macro_attribute]
pub fn java_packet(args: TokenStream, item: TokenStream) -> TokenStream {
    let packet_id_expr = parse_macro_input!(args as Expr);
    let ast = parse_macro_input!(item as DeriveInput);

    let name = &ast.ident;
    let (impl_generics, ty_generics, where_clause) = ast.generics.split_for_impl();

    quote! {
        #ast
        impl #impl_generics crate::packet::MultiVersionJavaPacket for #name #ty_generics #where_clause {
            #[must_use]
            #[inline]
            fn to_id(version: pumpkin_util::version::JavaMinecraftVersion) -> i32 {
                #packet_id_expr.to_id(version)
            }
        }
    }
    .into()
}

fn block_expr_to_id(expr: &Expr) -> proc_macro2::TokenStream {
    match expr {
        Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(lit_str),
            ..
        }) => {
            let val = lit_str.value();
            let name = val.strip_prefix("minecraft:").unwrap_or(&val);
            let const_ident = format_ident!("{}", name.to_shouty_snake_case());
            quote_spanned! { lit_str.span() => pumpkin_data::BlockId::#const_ident }
        }
        Expr::Path(syn::ExprPath { path, .. }) => {
            if path.segments.len() == 1 {
                let ident = &path.segments[0].ident;
                quote_spanned! { expr.span() => pumpkin_data::BlockId::#ident }
            } else if path.segments.len() == 2
                && (path.segments[0].ident == "Block" || path.segments[0].ident == "BlockId")
            {
                let ident = &path.segments[1].ident;
                quote_spanned! { expr.span() => pumpkin_data::BlockId::#ident }
            } else {
                quote_spanned! { expr.span() => pumpkin_data::BlockId::from(#expr) }
            }
        }
        _ => {
            quote_spanned! { expr.span() => pumpkin_data::BlockId::from(#expr) }
        }
    }
}

/// Marks a struct as representing a specific block (or blocks) by name, expression, or constant.
///
/// # Arguments
/// - `args` – One or more block names (e.g. `"stone"`, `"minecraft:stone"`), constants (e.g. `Block::STONE`, `BlockId::STONE`, `STONE`), or expressions.
/// - `item` – The input `TokenStream` representing the struct to implement `BlockMetadata` for.
#[proc_macro_attribute]
pub fn pumpkin_block(args: TokenStream, item: TokenStream) -> TokenStream {
    let input_item = item.clone();

    let args = parse_macro_input!(args with Punctuated<Expr, Token![,]>::parse_terminated);
    if args.is_empty() {
        abort_call_site!("expected at least one block argument");
    }

    let id_tokens: Vec<_> = args.iter().map(block_expr_to_id).collect();

    let ast = parse_macro_input!(item as DeriveInput);
    let name = &ast.ident;
    let (impl_generics, ty_generics, where_clause) = ast.generics.split_for_impl();

    let generated = quote! {
        impl #impl_generics crate::block::BlockMetadata for #name #ty_generics #where_clause {
            fn ids() -> Box<[pumpkin_data::BlockId]> {
                Box::new([ #(#id_tokens),* ])
            }
        }
    };

    // Combine the original item and new impl.
    let mut output = input_item;
    output.extend(TokenStream::from(generated));
    output
}

/// Marks a struct as representing a set of blocks from a given tag.
///
/// # Arguments
/// - `args` – The `TokenStream` representing the block tag literal or expression.
/// - `item` – The input `TokenStream` representing the struct to implement `BlockMetadata` for.
#[proc_macro_attribute]
pub fn pumpkin_block_from_tag(args: TokenStream, item: TokenStream) -> TokenStream {
    let original_item = item.clone();

    let arg_expr = parse_macro_input!(args as Expr);
    let ast = parse_macro_input!(item as DeriveInput);

    let name = &ast.ident;
    let (impl_generics, ty_generics, where_clause) = ast.generics.split_for_impl();

    let expanded = quote! {
        impl #impl_generics crate::block::BlockMetadata for #name #ty_generics #where_clause {
            fn ids() -> Box<[pumpkin_data::BlockId]> {
                pumpkin_data::tag::get_tag_ids(pumpkin_data::tag::RegistryKey::Block, #arg_expr)
                    .unwrap_or_else(|| panic!("Failed to get tag IDs for: {}", #arg_expr))
                    .iter()
                    .copied()
                    .map(pumpkin_data::BlockId::new_or_air)
                    .collect()
            }
        }
    };

    let mut output = original_item;
    output.extend(TokenStream::from(expanded));
    output
}

fn is_string_like_type(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Reference(type_ref) => {
            // `&'a str`
            matches!(type_ref.elem.as_ref(), syn::Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "str"))
        }
        syn::Type::Path(type_path) => type_path.path.segments.last().is_some_and(|seg| {
            //
            matches!(seg.ident.to_string().as_str(), "String" | "Cow" | "Bytes")
        }),
        _ => false,
    }
}

struct SerialValidationOptions {
    is_enum: bool,
    is_vec_or_slice: bool,
    is_string_like: bool,
    allow_big_endian: bool,
    allow_no_prefix_vec: bool,
}

fn validate_serial(
    target_span: proc_macro2::Span,
    fallback_span: proc_macro2::Span,
    serial: &SerialAttrs,
    opts: SerialValidationOptions,
) -> syn::Result<()> {
    if serial.is_varint && !opts.is_enum {
        return Err(syn::Error::new(
            target_span,
            "`#[serial(varint)]` is only supported on enums",
        ));
    }
    if serial.no_prefix && serial.u32_prefix {
        return Err(syn::Error::new(
            target_span,
            "`u32_prefix` and `no_prefix` are mutually exclusive",
        ));
    }
    if serial.u32_prefix && (opts.is_enum || !opts.is_vec_or_slice) {
        return Err(syn::Error::new(
            target_span,
            "`u32_prefix` can only be used on `Vec` or `[T]` fields",
        ));
    }
    if serial.max_items.is_some() && (opts.is_enum || !opts.is_vec_or_slice) {
        return Err(syn::Error::new(
            target_span,
            "`max_items` can only be used on `Vec` or `[T]` fields",
        ));
    }
    if serial.max_length.is_some() && (opts.is_enum || !opts.is_string_like) {
        return Err(syn::Error::new(
            target_span,
            "`max_length` can only be used on string-like fields",
        ));
    }
    if serial.no_prefix && serial.max_items.is_some() {
        return Err(syn::Error::new(
            target_span,
            "`max_items` cannot be used with `no_prefix`",
        ));
    }
    if serial.no_prefix && (opts.is_enum || !opts.is_vec_or_slice) {
        return Err(syn::Error::new(
            target_span,
            "`no_prefix` can only be used on `Vec` or `[T]` fields",
        ));
    }
    if opts.is_vec_or_slice && serial.no_prefix && !opts.allow_no_prefix_vec {
        return Err(syn::Error::new(
            fallback_span,
            "Cannot handle non-prefixed vecs or slices",
        ));
    }
    if (opts.is_vec_or_slice || opts.is_string_like) && serial.is_big_endian {
        return Err(syn::Error::new(
            target_span,
            "`big_endian` is not supported on vec or string-like fields",
        ));
    }
    if !opts.allow_big_endian && serial.is_big_endian {
        return Err(syn::Error::new(
            fallback_span,
            "Cannot handle big-endian encoded fields",
        ));
    }
    Ok(())
}

fn emit_bounded_read_field(
    ident: &syn::Ident,
    max_bound_expr: Option<&syn::Expr>,
    default_bound: u32,
    read_len_expr: proc_macro2::TokenStream,
    read_collection_expr: proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let field_name = ident.to_string();
    let max_bound = match max_bound_expr {
        Some(max_expr) => quote! {
            const MAX_LEN: u32 = #max_expr;
        },
        None => quote! {
            const MAX_LEN: u32 = #default_bound;
        },
    };

    quote! {
        #ident: {
            let len = #read_len_expr;
            {
                #max_bound
                if len > MAX_LEN {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "{} length {} exceeds maximum {}",
                            #field_name, len, MAX_LEN
                        ),
                    ));
                }
            }
            #read_collection_expr
        }
    }
}

#[rustfmt::skip]
#[proc_macro_derive(PacketWrite, attributes(serial))]
pub fn derive_serialize(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    if let syn::Data::Enum(data) = &input.data {
        return derive_enum_write(&input, data).into();
    }

    let fields = if let syn::Data::Struct(data) = &input.data {
        let field_tokens: Result<Vec<_>, syn::Error> = data.fields.iter().map(|f| {
            let ident = f.ident.as_ref().unwrap();
            let serial = check_serial_attributes(&f.attrs)?;
            let is_vec_or_slice = is_vec_or_slice(&f.ty);
            let is_string_like = is_string_like_type(&f.ty);
            validate_serial(
                f.span(),
                name.span(),
                &serial,
                SerialValidationOptions {
                    is_enum: false,
                    is_vec_or_slice,
                    is_string_like,
                    allow_big_endian: true,
                    allow_no_prefix_vec: true,
                },
            )?;

            if is_vec_or_slice || is_string_like {
                let field_name = ident.to_string();
                let bound_choice = if is_vec_or_slice {
                    serial.max_items.as_ref()
                } else {
                    serial.max_length.as_ref()
                };
                let default_val = if is_vec_or_slice {
                    DEFAULT_MAX_VEC_ITEMS
                } else {
                    DEFAULT_MAX_STRING_LEN
                };
                let max_bound = match bound_choice {
                    Some(max_expr) => quote! {
                        const MAX_LEN: u32 = #max_expr;
                    },
                    None => quote! {
                        const MAX_LEN: u32 = #default_val;
                    },
                };
                let max_check = quote! {
                    let len = <_ as crate::serial::PacketCollectionWrite>::collection_len(&self.#ident);
                    {
                        #max_bound
                        if len > (MAX_LEN as usize) {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!(
                                    "{} length {} exceeds maximum {}",
                                    #field_name,
                                    len,
                                    MAX_LEN
                                ),
                            ));
                        }
                    }
                };

                if is_vec_or_slice && serial.no_prefix {
                    Ok(quote! {
                        #max_check
                        <_ as crate::serial::PacketCollectionWrite>::write_collection(&self.#ident, writer)?;
                    })
                } else if is_vec_or_slice && serial.u32_prefix {
                    Ok(quote! {
                        #max_check
                        (len as u32).write(writer)?;
                        <_ as crate::serial::PacketCollectionWrite>::write_collection(&self.#ident, writer)?;
                    })
                } else {
                    Ok(quote! {
                        #max_check
                        crate::codec::var_uint::VarUInt(
                            len as u32
                        ).write(writer)?;
                        <_ as crate::serial::PacketCollectionWrite>::write_collection(&self.#ident, writer)?;
                    })
                }
            } else if serial.is_big_endian {
                Ok(quote! {
                    self.#ident.write_be(writer)?;
                })
            } else {
                Ok(quote! {
                    self.#ident.write(writer)?;
                })
            }
        }).collect();

        match field_tokens {
            Ok(tokens) => tokens,
            Err(err) => return err.to_compile_error().into(),
        }
    } else {
        return syn::Error::new(name.span(), "Only structs and enums are supported")
            .to_compile_error()
            .into();
    };

    let type_generic = match input.generics.params.len() {
        0 => quote! {},
        1 => quote! { <'_> },
        _ => {
            return syn::Error::new(name.span(), "Only up to one lifetime parameter is supported.")
            .to_compile_error()
            .into();
        }
    };

    let expanded = quote! {
        impl PacketWrite for #name #type_generic {
            fn write<W: std::io::Write>(&self, writer: &mut W) -> Result<(), std::io::Error> {
                #(#fields)*
                Ok(())
            }
        }
    };

    expanded.into()
}

#[rustfmt::skip]
#[proc_macro_derive(PacketRead, attributes(serial))]
pub fn derive_deserialize(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    if let syn::Data::Enum(data) = &input.data {
        return derive_enum_read(&input, data).into();
    }

    let fields = if let syn::Data::Struct(data) = &input.data {
        let field_tokens: Result<Vec<_>, syn::Error> = data.fields.iter().map(|f| {
            let ident = f.ident.as_ref().unwrap();
            let serial = check_serial_attributes(&f.attrs)?;
            let is_vec_or_slice = is_vec_or_slice(&f.ty);
            let is_string_like = is_string_like_type(&f.ty);
            validate_serial(
                f.span(),
                name.span(),
                &serial,
                SerialValidationOptions {
                    is_enum: false,
                    is_vec_or_slice,
                    is_string_like,
                    allow_big_endian: true,
                    allow_no_prefix_vec: false,
                },
            )?;

            if is_vec_or_slice {
                let read_len = if serial.u32_prefix {
                    quote! { <u32 as PacketRead>::read(reader)? }
                } else {
                    quote! { crate::codec::var_uint::VarUInt::read(reader)?.0 }
                };
                Ok(emit_bounded_read_field(
                    ident,
                    serial.max_items.as_ref(),
                    DEFAULT_MAX_VEC_ITEMS,
                    read_len,
                    quote! { <_ as crate::serial::PacketCollectionRead>::read_collection(reader, len as usize)? },
                ))
            } else if is_string_like {
                Ok(emit_bounded_read_field(
                    ident,
                    serial.max_length.as_ref(),
                    DEFAULT_MAX_STRING_LEN,
                    quote! { crate::codec::var_uint::VarUInt::read(reader)?.0 },
                    quote! { <_ as crate::serial::PacketCollectionRead>::read_collection(reader, len as usize)? },
                ))
            } else if serial.is_big_endian {
                Ok(quote! {
                    #ident: PacketRead::read_be(reader)?
                })
            } else {
                Ok(quote! {
                    #ident: PacketRead::read(reader)?
                })
            }
        }).collect();

        match field_tokens {
            Ok(tokens) => tokens,
            Err(err) => return err.to_compile_error().into(),
        }
    } else {
        return syn::Error::new(name.span(), "Only structs and enums are supported")
            .to_compile_error()
            .into();
    };

    let type_generic = match input.generics.params.len() {
        0 => quote! {},
        1 => quote! { <'static> },
        _ => {
            return syn::Error::new(name.span(), "Only up to one lifetime parameter is supported.")
            .to_compile_error()
            .into();
        }
    };

    let expanded = quote! {
        impl PacketRead for #name #type_generic {
            fn read<R: std::io::Read>(reader: &mut R) -> std::io::Result<Self> {
                Ok(Self {
                    #(#fields),*
                })
            }
        }
    };

    expanded.into()
}

#[rustfmt::skip]
#[proc_macro_derive(PacketReadSlice, attributes(serial))]
pub fn derive_deserialize_from_slice(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let name = &input.ident;

    if let syn::Data::Enum(data) = &input.data {
        return derive_enum_read_slice(&input, data).into();
    }

    let fields = if let syn::Data::Struct(data) = &input.data {
        let field_tokens: Result<Vec<_>, syn::Error> = data.fields.iter().map(|f| {
            let ident = f.ident.as_ref().unwrap();
            let serial = check_serial_attributes(&f.attrs)?;
            let is_vec_or_slice = is_vec_or_slice(&f.ty);
            let is_string_like = is_string_like_type(&f.ty);
            validate_serial(
                f.span(),
                name.span(),
                &serial,
                SerialValidationOptions {
                    is_enum: false,
                    is_vec_or_slice,
                    is_string_like,
                    allow_big_endian: false,
                    allow_no_prefix_vec: false,
                },
            )?;

            if is_vec_or_slice {
                let read_len = if serial.u32_prefix {
                    quote! { <u32 as PacketReadSlice>::read_slice(buf)? }
                } else {
                    quote! { crate::codec::var_uint::VarUInt::read_slice(buf)?.0 }
                };
                Ok(emit_bounded_read_field(
                    ident,
                    serial.max_items.as_ref(),
                    DEFAULT_MAX_VEC_ITEMS,
                    read_len,
                    quote! { <_ as crate::serial::PacketCollectionReadSlice>::read_collection_slice(buf, len as usize)? },
                ))
            } else if is_string_like {
                Ok(emit_bounded_read_field(
                    ident,
                    serial.max_length.as_ref(),
                    DEFAULT_MAX_STRING_LEN,
                    quote! { crate::codec::var_uint::VarUInt::read_slice(buf)?.0 },
                    quote! { <_ as crate::serial::PacketCollectionReadSlice>::read_collection_slice(buf, len as usize)? },
                ))
            } else {
                Ok(quote! {
                    #ident: PacketReadSlice::read_slice(buf)?
                })
            }
        }).collect();

        match field_tokens {
            Ok(tokens) => tokens,
            Err(err) => return err.to_compile_error().into(),
        }
    } else {
        return syn::Error::new(name.span(), "Only structs and enums are supported")
            .to_compile_error()
            .into();
    };

    let expanded = quote! {
        impl<'a> PacketReadSlice<'a> for #name<'a> {
            fn read_slice(buf: &mut &'a [u8]) -> std::io::Result<Self> {
                Ok(Self {
                    #(#fields),*
                })
            }
        }
    };

    expanded.into()
}

/// How a unit enum's discriminant is laid out on the wire.
struct EnumRepr {
    /// The integer type from `#[repr(..)]`.
    ty: syn::Ident,
    /// `Some(path)` when the discriminant is variable-length encoded.
    varint: Option<proc_macro2::TokenStream>,
    is_big_endian: bool,
}

impl EnumRepr {
    fn read_expr(&self, reader: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
        let ty = &self.ty;
        match (&self.varint, self.is_big_endian) {
            (Some(codec), _) => quote! { #codec::read(#reader)?.0 },
            (None, true) => quote! { <#ty as PacketRead>::read_be(#reader)? },
            (None, false) => quote! { <#ty as PacketRead>::read(#reader)? },
        }
    }

    fn read_slice_expr(&self) -> proc_macro2::TokenStream {
        let ty = &self.ty;
        match (&self.varint, self.is_big_endian) {
            (Some(codec), _) => quote! { #codec::read_slice(buf)?.0 },
            (None, true) => syn::Error::new(ty.span(), "Cannot read big-endian enums from a slice")
                .to_compile_error(),
            (None, false) => quote! { <#ty as PacketReadSlice>::read_slice(buf)? },
        }
    }

    fn write_expr(&self) -> proc_macro2::TokenStream {
        let ty = &self.ty;
        match (&self.varint, self.is_big_endian) {
            (Some(codec), _) => quote! { #codec(*self as #ty).write(writer) },
            (None, true) => quote! { (*self as #ty).write_be(writer) },
            (None, false) => quote! { (*self as #ty).write(writer) },
        }
    }
}

fn parse_enum_repr_ty(input: &DeriveInput) -> syn::Result<syn::Ident> {
    let mut ty = None;
    for attr in &input.attrs {
        if attr.path().is_ident("repr")
            && let Ok(ident) = attr.parse_args::<syn::Ident>()
        {
            ty = Some(ident);
        }
    }

    ty.ok_or_else(|| {
        syn::Error::new(
            input.ident.span(),
            "Serializable enums need an explicit `#[repr(..)]` integer type",
        )
    })
}

/// Reads the discriminant layout from `#[repr(..)]` plus an optional
/// `#[serial(varint)]` / `#[serial(big_endian)]` on the enum itself.
fn parse_enum_repr(input: &DeriveInput) -> syn::Result<EnumRepr> {
    let ty = parse_enum_repr_ty(input)?;

    let serial = check_serial_attributes(&input.attrs)?;
    let is_big_endian = serial.is_big_endian;
    let is_varint = serial.is_varint;

    let varint = if is_varint {
        Some(match ty.to_string().as_str() {
            "i32" => quote! { crate::codec::var_int::VarInt },
            "u32" => quote! { crate::codec::var_uint::VarUInt },
            "i64" => quote! { crate::codec::var_long::VarLong },
            "u64" => quote! { crate::codec::var_ulong::VarULong },
            other => {
                return Err(syn::Error::new(
                    ty.span(),
                    format!("No variable-length encoding exists for `{}`", other),
                ));
            }
        })
    } else {
        None
    };

    Ok(EnumRepr {
        ty,
        varint,
        is_big_endian,
    })
}

fn unit_enum_variants(data: &syn::DataEnum) -> syn::Result<Vec<&syn::Ident>> {
    data.variants
        .iter()
        .map(|variant| {
            if !matches!(variant.fields, Fields::Unit) {
                return Err(syn::Error::new(
                    variant.span(),
                    "Only field-less enum variants are supported",
                ));
            }
            Ok(&variant.ident)
        })
        .collect()
}

fn derive_enum_read(input: &DeriveInput, data: &syn::DataEnum) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let repr = match parse_enum_repr(input) {
        Ok(repr) => repr,
        Err(err) => return err.to_compile_error(),
    };
    let ty = &repr.ty;
    let variants = match unit_enum_variants(data) {
        Ok(variants) => variants,
        Err(err) => return err.to_compile_error(),
    };
    let read = repr.read_expr(&quote! { reader });

    quote! {
        impl PacketRead for #name {
            fn read<R: std::io::Read>(reader: &mut R) -> Result<Self, std::io::Error> {
                let value = #read;
                #(
                    if value == Self::#variants as #ty {
                        return Ok(Self::#variants);
                    }
                )*
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(concat!("Invalid ", stringify!(#name), ": {}"), value),
                ))
            }
        }
    }
}

fn derive_enum_read_slice(input: &DeriveInput, data: &syn::DataEnum) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let repr = match parse_enum_repr(input) {
        Ok(repr) => repr,
        Err(err) => return err.to_compile_error(),
    };
    let ty = &repr.ty;
    let variants = match unit_enum_variants(data) {
        Ok(variants) => variants,
        Err(err) => return err.to_compile_error(),
    };
    let read = repr.read_slice_expr();

    quote! {
        impl<'a> PacketReadSlice<'a> for #name {
            fn read_slice(buf: &mut &'a [u8]) -> Result<Self, std::io::Error> {
                let value = #read;
                #(
                    if value == Self::#variants as #ty {
                        return Ok(Self::#variants);
                    }
                )*
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(concat!("Invalid ", stringify!(#name), ": {}"), value),
                ))
            }
        }
    }
}

/// Emits `PacketWrite` for a field-less enum.
fn derive_enum_write(input: &DeriveInput, data: &syn::DataEnum) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let repr = match parse_enum_repr(input) {
        Ok(repr) => repr,
        Err(err) => return err.to_compile_error(),
    };
    let _ = match unit_enum_variants(data) {
        Ok(variants) => variants,
        Err(err) => return err.to_compile_error(),
    };
    let write = repr.write_expr();

    quote! {
        impl PacketWrite for #name {
            fn write<W: std::io::Write>(&self, writer: &mut W) -> Result<(), std::io::Error> {
                #write
            }
        }
    }
}

#[proc_macro_derive(TryFromRepr)]
pub fn derive_try_from_repr(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_try_from_repr(&input) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

fn expand_try_from_repr(input: &DeriveInput) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;

    let syn::Data::Enum(data) = &input.data else {
        return Err(syn::Error::new(
            name.span(),
            "`TryFromRepr` only supports enums",
        ));
    };

    let ty = parse_enum_repr_ty(input)?;
    let variants = unit_enum_variants(data)?;

    Ok(quote! {
        impl ::core::convert::TryFrom<#ty> for #name {
            type Error = #ty;

            fn try_from(value: #ty) -> ::core::result::Result<Self, Self::Error> {
                #(
                    if value == Self::#variants as #ty {
                        return ::core::result::Result::Ok(Self::#variants);
                    }
                )*
                ::core::result::Result::Err(value)
            }
        }
    })
}

/// Checks a field's `#[serial(...)]` attributes.
///
/// # Arguments
/// - `attrs` – Slice of `Attribute`s to inspect for serial-specific metadata.
///
/// # Returns
/// Parsed `SerialAttrs`.
fn check_serial_attributes(attrs: &[Attribute]) -> syn::Result<SerialAttrs> {
    let mut out = SerialAttrs {
        is_big_endian: false,
        no_prefix: false,
        u32_prefix: false,
        is_varint: false,
        max_items: None,
        max_length: None,
    };

    for attr in attrs {
        if attr.path().is_ident("serial") {
            attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("big_endian") {
                    out.is_big_endian = true;
                    Ok(())
                } else if meta.path.is_ident("no_prefix") {
                    out.no_prefix = true;
                    Ok(())
                } else if meta.path.is_ident("u32_prefix") {
                    out.u32_prefix = true;
                    Ok(())
                } else if meta.path.is_ident("varint") {
                    out.is_varint = true;
                    Ok(())
                } else if meta.path.is_ident("max_items") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.max_items = Some(expr);
                    Ok(())
                } else if meta.path.is_ident("max_length") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.max_length = Some(expr);
                    Ok(())
                } else {
                    Err(meta.error(
                        "expected `big_endian`, `no_prefix`, `varint`, `max_items = ...`, or `max_length = ...`",
                    ))
                }
            })?;
        }
    }

    Ok(out)
}

/// Returns `true` if the type is a `Vec<_>` or a slice reference `&[T]` / `&'a [T]`.
///
/// # Arguments
/// - `ty` – The `Type` to check.
///
/// # Returns
/// `true` if the type is a `Vec` or a slice reference, otherwise `false`.
fn is_vec_or_slice(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Path(type_path) => type_path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Vec"),
        syn::Type::Reference(type_ref) => matches!(type_ref.elem.as_ref(), syn::Type::Slice(_)),
        _ => false,
    }
}

struct TranslateCrossInput {
    java_expr: syn::Expr,
    bedrock_expr: syn::Expr,
    args: Vec<syn::Expr>,
}

impl syn::parse::Parse for TranslateCrossInput {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let java_expr: syn::Expr = input.parse()?;
        let _ = input.parse::<syn::Token![,]>()?;
        let bedrock_expr: syn::Expr = input.parse()?;

        let mut args = Vec::new();
        while !input.is_empty() {
            let _ = input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break;
            }
            args.push(input.parse()?);
        }

        Ok(Self {
            java_expr,
            bedrock_expr,
            args,
        })
    }
}

fn eval_translation_key_expr(expr: &syn::Expr) -> Option<(&'static str, proc_macro2::Span)> {
    match expr {
        syn::Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(lit_str),
            ..
        }) => {
            // Leaking string slice here is fine since this runs during compilation inside proc macro
            let s = Box::leak(lit_str.value().into_boxed_str());
            Some((s, lit_str.span()))
        }
        _ => None,
    }
}

const fn count_placeholders(format_str: &str) -> usize {
    let mut count = 0;
    let bytes = format_str.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'%' {
                i += 2;
                continue;
            }
            // Handle positional specifiers like %1$s, %2$d
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'$' {
                count += 1;
                i = j + 2; // skip past specifier character following $ (e.g., $s)
                continue;
            }
            // Handle optional width/flags before specifier type like %s, %d, %f, %1s
            count += 1;
            i = j + 1; // skip past specifier character
            continue;
        }
        i += 1;
    }
    count
}

/// Validates translation keys and arguments at compile-time and returns a `TextComponent`.
#[proc_macro]
pub fn translate_cross(input: TokenStream) -> TokenStream {
    let TranslateCrossInput {
        java_expr,
        bedrock_expr,
        args,
    } = parse_macro_input!(input as TranslateCrossInput);

    if let Some((java_str, span)) = eval_translation_key_expr(&java_expr) {
        let expected = count_placeholders(java_str);
        // Java translation keys from generated constants might differ from Bedrock key placeholder formats
        if expected != args.len() && matches!(java_expr, syn::Expr::Lit(_)) {
            return syn::Error::new(
                span,
                format!(
                    "Java translation key `{}` expects {} argument(s), but {} were provided",
                    java_str,
                    expected,
                    args.len()
                ),
            )
            .to_compile_error()
            .into();
        }
    }

    if let Some((bedrock_str, span)) = eval_translation_key_expr(&bedrock_expr) {
        let expected = count_placeholders(bedrock_str);
        if expected != args.len() && matches!(bedrock_expr, syn::Expr::Lit(_)) {
            return syn::Error::new(
                span,
                format!(
                    "Bedrock translation key `{}` expects {} argument(s), but {} were provided",
                    bedrock_str,
                    expected,
                    args.len()
                ),
            )
            .to_compile_error()
            .into();
        }
    }

    let expanded = quote! {
        {
            #[allow(deprecated)]
            pumpkin_util::text::TextComponent::translate_cross(#java_expr, #bedrock_expr, vec![#(#args),*])
        }
    };

    expanded.into()
}

struct TranslateJavaInput {
    java_expr: syn::Expr,
    args: Vec<syn::Expr>,
}

impl syn::parse::Parse for TranslateJavaInput {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let java_expr: syn::Expr = input.parse()?;

        let mut args = Vec::new();
        while !input.is_empty() {
            let _ = input.parse::<syn::Token![,]>()?;
            if input.is_empty() {
                break;
            }
            args.push(input.parse()?);
        }

        Ok(Self { java_expr, args })
    }
}

/// Validates Java translation keys and arguments at compile-time and returns a `TextComponent`.
#[deprecated(
    since = "0.1.0",
    note = "Use `pumpkin_macros::translate_cross!` macro instead for cross-platform (Java & Bedrock) translation support."
)]
#[proc_macro]
pub fn translate_java(input: TokenStream) -> TokenStream {
    let TranslateJavaInput { java_expr, args } = parse_macro_input!(input as TranslateJavaInput);

    if let Some((java_str, span)) = eval_translation_key_expr(&java_expr) {
        let expected = count_placeholders(java_str);
        if expected != args.len() {
            return syn::Error::new(
                span,
                format!(
                    "Java translation key `{}` expects {} argument(s), but {} were provided",
                    java_str,
                    expected,
                    args.len()
                ),
            )
            .to_compile_error()
            .into();
        }
    }

    let expanded = quote! {
        {
            #[allow(deprecated)]
            pumpkin_util::text::TextComponent::translate(#java_expr, vec![#(#args),*])
        }
    };

    expanded.into()
}
