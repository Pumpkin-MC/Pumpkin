#![allow(clippy::unwrap_used, clippy::expect_used)]

use heck::ToShoutySnakeCase;
use proc_macro::TokenStream;
use proc_macro_error2::{abort, abort_call_site};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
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
    min_items: Option<syn::Expr>,
    min_length: Option<syn::Expr>,
    max_item_length: Option<syn::Expr>,
    minimum: Option<syn::Expr>,
    maximum: Option<syn::Expr>,
    is_other: bool,
    write_with: Option<syn::Path>,
    redundant_tag: Option<syn::Path>,
    redundant_as_str: bool,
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

fn is_int_type(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Path(type_path) => type_path.path.segments.last().is_some_and(|seg| {
            //
            matches!(
                seg.ident.to_string().as_str(),
                "u8" | "i8" | "u16" | "i16" | "u32" | "i32" | "u64" | "i64"
            )
        }),
        _ => false,
    }
}

#[derive(Clone, Copy)]
struct SerialValidationOptions {
    is_enum: bool,
    is_vec_or_slice: bool,
    is_string_like: bool,
    is_int: bool,
    is_optional: bool,
    is_varint_int: bool,
    allow_big_endian: bool,
    allow_no_prefix_vec: bool,
}

fn validate_serial(
    target_span: proc_macro2::Span,
    fallback_span: proc_macro2::Span,
    serial: &SerialAttrs,
    opts: SerialValidationOptions,
) -> syn::Result<()> {
    if serial.is_varint && !opts.is_enum && !opts.is_varint_int {
        return Err(syn::Error::new(
            target_span,
            "`#[serial(varint)]` is only supported on enums and `i32`, `u32`, `i64` or `u64` fields",
        ));
    }
    if serial.write_with.is_some()
        && (opts.is_enum
            || opts.is_string_like
            || serial.is_varint
            || serial.is_big_endian
            || serial.max_item_length.is_some())
    {
        return Err(syn::Error::new(
            target_span,
            "`write_with` cannot be used on enums or string-like fields, or with `varint`, `big_endian` or `max_item_length`",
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
    if serial.min_items.is_some() && (opts.is_enum || !opts.is_vec_or_slice) {
        return Err(syn::Error::new(
            target_span,
            "`min_items` can only be used on `Vec` or `[T]` fields",
        ));
    }
    if serial.min_length.is_some() && (opts.is_enum || !opts.is_string_like) {
        return Err(syn::Error::new(
            target_span,
            "`min_length` can only be used on string-like fields",
        ));
    }
    if serial.max_item_length.is_some()
        && (opts.is_enum || !opts.is_vec_or_slice || serial.no_prefix || serial.u32_prefix)
    {
        return Err(syn::Error::new(
            target_span,
            "`max_item_length` can only be used on length-prefixed `Vec` or `[T]` fields of strings",
        ));
    }
    if serial.no_prefix && opts.is_optional {
        return Err(syn::Error::new(
            target_span,
            "`no_prefix` cannot be used on `Option` fields",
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
    if serial.maximum.is_some() && (opts.is_enum || !opts.is_int) {
        return Err(syn::Error::new(
            target_span,
            "`maximum` can only be used on integer fields",
        ));
    }
    if serial.minimum.is_some() && (opts.is_enum || !opts.is_int) {
        return Err(syn::Error::new(
            target_span,
            "`minimum` can only be used on integer fields",
        ));
    }
    Ok(())
}

fn emit_max_len_const(
    max_bound_expr: Option<&syn::Expr>,
    default_bound: u32,
) -> proc_macro2::TokenStream {
    max_bound_expr.map_or_else(
        || quote! { const MAX_LEN: u32 = #default_bound; },
        |max_expr| quote! { const MAX_LEN: u32 = #max_expr; },
    )
}

fn emit_bounded_read(
    label: &str,
    max_bound_expr: Option<&syn::Expr>,
    min_bound_expr: Option<&syn::Expr>,
    default_bound: u32,
    read_len_expr: &proc_macro2::TokenStream,
    read_collection_expr: &proc_macro2::TokenStream,
) -> proc_macro2::TokenStream {
    let max_bound = emit_max_len_const(max_bound_expr, default_bound);
    let min_check = min_bound_expr.map(|min_expr| {
        quote! {
            {
                const MIN_LEN: u32 = #min_expr;
                if len < MIN_LEN {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{} length {} is below minimum {}", #label, len, MIN_LEN),
                    ));
                }
            }
        }
    });

    quote! {
        {
            let len = #read_len_expr;
            {
                #max_bound
                if len > MAX_LEN {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("{} length {} exceeds maximum {}", #label, len, MAX_LEN),
                    ));
                }
            }
            #min_check
            #read_collection_expr
        }
    }
}

fn emit_bounded_write_check(
    label: &str,
    access: &proc_macro2::TokenStream,
    max_bound_expr: Option<&syn::Expr>,
    default_bound: u32,
) -> proc_macro2::TokenStream {
    let max_bound = emit_max_len_const(max_bound_expr, default_bound);
    quote! {
        let len = <_ as crate::serial::PacketCollectionWrite>::collection_len(#access);
        {
            #max_bound
            if len > (MAX_LEN as usize) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} length {} exceeds maximum {}", #label, len, MAX_LEN),
                ));
            }
        }
    }
}

fn emit_int_bounds_check(
    label: &str,
    ty: &syn::Type,
    value_expr: &proc_macro2::TokenStream,
    min_expr: Option<&syn::Expr>,
    max_expr: Option<&syn::Expr>,
) -> proc_macro2::TokenStream {
    let min_check = min_expr.map(|expr| {
        quote! {
            const MIN_VALUE: #ty = #expr;
            if value < MIN_VALUE {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} value {} is below minimum {}", #label, value, MIN_VALUE),
                ));
            }
        }
    });

    let max_check = max_expr.map(|expr| {
        quote! {
            const MAX_VALUE: #ty = #expr;
            if value > MAX_VALUE {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} value {} is above maximum {}", #label, value, MAX_VALUE),
                ));
            }
        }
    });

    if min_check.is_none() && max_check.is_none() {
        return quote! {};
    }

    quote! {
        {
            let value = #value_expr;
            #min_check
            #max_check
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodecMode {
    Read,
    ReadSlice,
    Write,
}

impl CodecMode {
    fn read_call(self, ty: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
        match self {
            Self::ReadSlice => quote! { <#ty as PacketReadSlice>::read_slice(buf)? },
            Self::Read | Self::Write => quote! { <#ty as PacketRead>::read(reader)? },
        }
    }

    fn read_collection(self) -> proc_macro2::TokenStream {
        match self {
            Self::ReadSlice => quote! {
                <_ as crate::serial::PacketCollectionReadSlice>::read_collection_slice(buf, len as usize)?
            },
            Self::Read | Self::Write => quote! {
                <_ as crate::serial::PacketCollectionRead>::read_collection(reader, len as usize)?
            },
        }
    }
}

fn option_inner(ty: &syn::Type) -> Option<&syn::Type> {
    let syn::Type::Path(type_path) = ty else {
        return None;
    };
    let segment = type_path.path.segments.last()?;
    if segment.ident != "Option" {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &segment.arguments else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(inner) => Some(inner),
        _ => None,
    }
}

struct FieldCodec {
    serial: SerialAttrs,
    ty: syn::Type,
    label: String,
    is_vec: bool,
    is_str: bool,
    is_int: bool,
    optional: bool,
    varint: Option<proc_macro2::TokenStream>,
}

fn varint_codec(ty: &syn::Type) -> Option<proc_macro2::TokenStream> {
    let syn::Type::Path(type_path) = ty else {
        return None;
    };
    let ident = type_path.path.get_ident()?;
    match ident.to_string().as_str() {
        "i32" => Some(quote! { crate::codec::var_int::VarInt }),
        "u32" => Some(quote! { crate::codec::var_uint::VarUInt }),
        "i64" => Some(quote! { crate::codec::var_long::VarLong }),
        "u64" => Some(quote! { crate::codec::var_ulong::VarULong }),
        _ => None,
    }
}

impl FieldCodec {
    fn new(
        field: &Field,
        index: usize,
        owner_span: proc_macro2::Span,
        mode: CodecMode,
    ) -> syn::Result<Self> {
        let serial = check_serial_attributes(&field.attrs)?;
        if serial.write_with.is_some() && mode != CodecMode::Write {
            return Err(syn::Error::new(
                field.span(),
                "`write_with` fields can only be derived for `PacketWrite`",
            ));
        }
        let label = field
            .ident
            .as_ref()
            .map_or_else(|| index.to_string(), |ident| ident.unraw().to_string());
        let wants_collection = serial.max_items.is_some()
            || serial.max_length.is_some()
            || serial.min_items.is_some()
            || serial.min_length.is_some()
            || serial.u32_prefix
            || serial.no_prefix
            || serial.is_varint
            || serial.max_item_length.is_some();
        let (ty, optional) = match option_inner(&field.ty) {
            Some(inner) if wants_collection => (inner, true),
            _ => (&field.ty, false),
        };
        let is_vec = is_vec_or_slice(ty);
        let is_str = is_string_like_type(ty);
        let is_int = is_int_type(ty);
        let varint = if serial.is_varint {
            varint_codec(ty)
        } else {
            None
        };
        validate_serial(
            field.span(),
            owner_span,
            &serial,
            SerialValidationOptions {
                is_enum: false,
                is_vec_or_slice: is_vec,
                is_string_like: is_str,
                is_optional: optional,
                is_varint_int: varint.is_some(),
                allow_big_endian: mode != CodecMode::ReadSlice,
                allow_no_prefix_vec: mode == CodecMode::Write,
                is_int,
            },
        )?;
        Ok(Self {
            serial,
            ty: field.ty.clone(),
            label,
            is_vec,
            is_str,
            is_int,
            optional,
            varint,
        })
    }

    const fn bounds(&self) -> (Option<&syn::Expr>, Option<&syn::Expr>, u32) {
        if self.is_vec {
            (
                self.serial.max_items.as_ref(),
                self.serial.min_items.as_ref(),
                DEFAULT_MAX_VEC_ITEMS,
            )
        } else {
            (
                self.serial.max_length.as_ref(),
                self.serial.min_length.as_ref(),
                DEFAULT_MAX_STRING_LEN,
            )
        }
    }

    fn read_expr(&self, mode: CodecMode) -> proc_macro2::TokenStream {
        let value = if self.is_vec || self.is_str {
            let read_len = if self.serial.u32_prefix {
                mode.read_call(&quote! { u32 })
            } else {
                let read = mode.read_call(&quote! { crate::codec::var_uint::VarUInt });
                quote! { #read.0 }
            };
            let (max, min, default) = self.bounds();
            let collect = self.serial.max_item_length.as_ref().map_or_else(
                || mode.read_collection(),
                |max_item| {
                    let item_len = mode.read_call(&quote! { crate::codec::var_uint::VarUInt });
                    let item = emit_bounded_read(
                        &format!("{} item", self.label),
                        Some(max_item),
                        None,
                        DEFAULT_MAX_STRING_LEN,
                        &quote! { #item_len.0 },
                        &mode.read_collection(),
                    );
                    quote! {
                        {
                            let mut __items = Vec::with_capacity((len as usize).min(1024));
                            for _ in 0..len {
                                __items.push(#item);
                            }
                            __items
                        }
                    }
                },
            );
            emit_bounded_read(&self.label, max, min, default, &read_len, &collect)
        } else if let Some(codec) = &self.varint {
            let read = mode.read_call(codec);
            quote! { #read.0 }
        } else if self.serial.is_big_endian {
            quote! { <_ as PacketRead>::read_be(reader)? }
        } else {
            mode.read_call(&quote! { _ })
        };

        let value =
            if self.is_int && (self.serial.minimum.is_some() || self.serial.maximum.is_some()) {
                let check = emit_int_bounds_check(
                    &self.label,
                    &self.ty,
                    &quote! { value },
                    self.serial.minimum.as_ref(),
                    self.serial.maximum.as_ref(),
                );
                quote! {
                    {
                        let value = #value;
                        #check
                        value
                    }
                }
            } else {
                value
            };

        if self.optional {
            let flag = mode.read_call(&quote! { bool });
            quote! { if #flag { Some(#value) } else { None } }
        } else {
            value
        }
    }

    fn write_stmts(&self, access: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
        if self.optional {
            let inner = self.write_value(&quote! { __inner });
            quote! {
                match #access {
                    Some(__inner) => {
                        PacketWrite::write(&true, writer)?;
                        #inner
                    }
                    None => PacketWrite::write(&false, writer)?,
                }
            }
        } else {
            self.write_value(access)
        }
    }

    fn write_value(&self, access: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
        if self.is_vec || self.is_str {
            let (max, _, default) = self.bounds();
            let check = emit_bounded_write_check(&self.label, access, max, default);
            let prefix = if self.serial.no_prefix {
                quote! {}
            } else if self.serial.u32_prefix {
                quote! { PacketWrite::write(&(len as u32), writer)?; }
            } else {
                quote! { PacketWrite::write(&crate::codec::var_uint::VarUInt(len as u32), writer)?; }
            };
            let body = self.serial.max_item_length.as_ref().map_or_else(
                || {
                    self.serial.write_with.as_ref().map_or_else(
                        || {
                            quote! {
                                <_ as crate::serial::PacketCollectionWrite>::write_collection(#access, writer)?;
                            }
                        },
                        |write_with| {
                            quote! {
                                for __item in #access {
                                    #write_with(__item, writer)?;
                                }
                            }
                        },
                    )
                },
                |max_item| {
                    let item_check = emit_bounded_write_check(
                        &format!("{} item", self.label),
                        &quote! { __item },
                        Some(max_item),
                        DEFAULT_MAX_STRING_LEN,
                    );
                    quote! {
                        for __item in #access {
                            #item_check
                            PacketWrite::write(&crate::codec::var_uint::VarUInt(len as u32), writer)?;
                            <_ as crate::serial::PacketCollectionWrite>::write_collection(__item, writer)?;
                        }
                    }
                },
            );
            quote! {
                {
                    #check
                    #prefix
                    #body
                }
            }
        } else if let Some(write_with) = &self.serial.write_with {
            quote! { #write_with(#access, writer)?; }
        } else if self.is_int {
            let check = emit_int_bounds_check(
                &self.label,
                &self.ty,
                &quote! { *#access },
                self.serial.minimum.as_ref(),
                self.serial.maximum.as_ref(),
            );

            if let Some(codec) = &self.varint {
                quote! {
                    #check
                    PacketWrite::write(&#codec(*#access), writer)?;
                }
            } else if self.serial.is_big_endian {
                quote! {
                    #check
                    PacketWrite::write_be(#access, writer)?;
                }
            } else {
                quote! {
                    #check
                    PacketWrite::write(#access, writer)?;
                }
            }
        } else {
            quote! { PacketWrite::write(#access, writer)?; }
        }
    }
}

fn field_codecs(
    fields: &Fields,
    owner_span: proc_macro2::Span,
    mode: CodecMode,
) -> syn::Result<Vec<FieldCodec>> {
    fields
        .iter()
        .enumerate()
        .map(|(index, field)| FieldCodec::new(field, index, owner_span, mode))
        .collect()
}

fn construct(
    fields: &Fields,
    path: &proc_macro2::TokenStream,
    codecs: &[FieldCodec],
    mode: CodecMode,
) -> proc_macro2::TokenStream {
    let values = codecs.iter().map(|codec| codec.read_expr(mode));
    match fields {
        Fields::Named(named) => {
            let names = named.named.iter().map(|field| &field.ident);
            quote! { #path { #(#names: #values),* } }
        }
        Fields::Unnamed(_) => quote! { #path( #(#values),* ) },
        Fields::Unit => quote! { #path },
    }
}

fn field_member(field: &Field, index: usize) -> syn::Member {
    field.ident.clone().map_or_else(
        || syn::Member::Unnamed(syn::Index::from(index)),
        syn::Member::Named,
    )
}

fn impl_header(input: &DeriveInput, mode: CodecMode) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;
    let has_lifetime = match input.generics.params.len() {
        0 => false,
        1 => true,
        _ => {
            return Err(syn::Error::new(
                name.span(),
                "Only up to one lifetime parameter is supported.",
            ));
        }
    };
    Ok(match (mode, has_lifetime) {
        (CodecMode::Write, false) => quote! { impl PacketWrite for #name },
        (CodecMode::Write, true) => quote! { impl PacketWrite for #name<'_> },
        (CodecMode::Read, false) => quote! { impl PacketRead for #name },
        (CodecMode::Read, true) => quote! { impl PacketRead for #name<'static> },
        (CodecMode::ReadSlice, false) => quote! { impl<'a> PacketReadSlice<'a> for #name },
        (CodecMode::ReadSlice, true) => quote! { impl<'a> PacketReadSlice<'a> for #name<'a> },
    })
}

fn codec_fn(mode: CodecMode, body: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
    match mode {
        CodecMode::Write => quote! {
            fn write<W: std::io::Write>(&self, writer: &mut W) -> Result<(), std::io::Error> {
                #body
            }
        },
        CodecMode::Read => quote! {
            fn read<R: std::io::Read>(reader: &mut R) -> std::io::Result<Self> {
                #body
            }
        },
        CodecMode::ReadSlice => quote! {
            fn read_slice(buf: &mut &'a [u8]) -> std::io::Result<Self> {
                #body
            }
        },
    }
}

fn derive_codec(input: TokenStream, mode: CodecMode) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    let result = match &input.data {
        syn::Data::Struct(data) => derive_struct(&input, data, mode),
        syn::Data::Enum(data) => derive_enum(&input, data, mode),
        syn::Data::Union(_) => Err(syn::Error::new(
            input.ident.span(),
            "Only structs and enums are supported",
        )),
    };
    result.unwrap_or_else(syn::Error::into_compile_error).into()
}

#[proc_macro_derive(PacketWrite, attributes(serial))]
pub fn derive_serialize(input: TokenStream) -> TokenStream {
    derive_codec(input, CodecMode::Write)
}

#[proc_macro_derive(PacketRead, attributes(serial))]
pub fn derive_deserialize(input: TokenStream) -> TokenStream {
    derive_codec(input, CodecMode::Read)
}

#[proc_macro_derive(PacketReadSlice, attributes(serial))]
pub fn derive_deserialize_from_slice(input: TokenStream) -> TokenStream {
    derive_codec(input, CodecMode::ReadSlice)
}

fn derive_struct(
    input: &DeriveInput,
    data: &syn::DataStruct,
    mode: CodecMode,
) -> syn::Result<proc_macro2::TokenStream> {
    let codecs = field_codecs(&data.fields, input.ident.span(), mode)?;
    let body = if mode == CodecMode::Write {
        let stmts = data
            .fields
            .iter()
            .zip(&codecs)
            .enumerate()
            .map(|(index, (field, codec))| {
                let member = field_member(field, index);
                codec.write_stmts(&quote! { &self.#member })
            });
        quote! {
            #(#stmts)*
            Ok(())
        }
    } else {
        let value = construct(&data.fields, &quote! { Self }, &codecs, mode);
        quote! { Ok(#value) }
    };
    let header = impl_header(input, mode)?;
    let function = codec_fn(mode, &body);
    Ok(quote! {
        #header {
            #function
        }
    })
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

    fn write_value_stmt(&self, value: &proc_macro2::TokenStream) -> proc_macro2::TokenStream {
        match (&self.varint, self.is_big_endian) {
            (Some(codec), _) => quote! { PacketWrite::write(&#codec(#value), writer)?; },
            (None, true) => quote! { PacketWrite::write_be(&#value, writer)?; },
            (None, false) => quote! { PacketWrite::write(&#value, writer)?; },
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
                    format!("No variable-length encoding exists for `{other}`"),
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

struct RedundantTagSpec<'a> {
    tag_enum: &'a syn::Path,
    as_str: bool,
}

impl<'a> RedundantTagSpec<'a> {
    fn from_serial(span: proc_macro2::Span, serial: &'a SerialAttrs) -> syn::Result<Option<Self>> {
        match (&serial.redundant_tag, serial.redundant_as_str) {
            (Some(tag_enum), as_str) => Ok(Some(Self { tag_enum, as_str })),
            (None, true) => Err(syn::Error::new(
                span,
                "`redundant_as_str` requires `redundant_tag = ...`",
            )),
            (None, false) => Ok(None),
        }
    }

    fn write_stmt(&self, variant_ident: &syn::Ident) -> proc_macro2::TokenStream {
        let tag_enum = self.tag_enum;
        let variant_expr = quote! { #tag_enum::#variant_ident };
        if self.as_str {
            quote! {
                crate::bedrock::enum_as_str::EnumAsStr::from(#variant_expr).write(writer)?;
            }
        } else {
            quote! {
                #variant_expr.write(writer)?;
            }
        }
    }

    fn read_expr(&self, mode: CodecMode) -> proc_macro2::TokenStream {
        let tag_enum = self.tag_enum;
        if self.as_str {
            let read =
                mode.read_call(&quote! { crate::bedrock::enum_as_str::EnumAsStr<#tag_enum> });
            quote! { #read.0 }
        } else {
            mode.read_call(&quote! { #tag_enum })
        }
    }

    fn check_stmt(&self, variant_ident: &syn::Ident) -> proc_macro2::TokenStream {
        let tag_enum = self.tag_enum;
        quote! {
            if __redundant_tag != #tag_enum::#variant_ident {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    concat!(
                        "Mismatched redundant tag for variant ",
                        stringify!(#variant_ident)
                    ),
                ));
            }
        }
    }
}

fn variant_discriminants(data: &syn::DataEnum) -> Vec<proc_macro2::TokenStream> {
    let mut previous: Option<proc_macro2::TokenStream> = None;
    data.variants
        .iter()
        .map(|variant| {
            let discriminant = match (&variant.discriminant, &previous) {
                (Some((_, expr)), _) => quote! { (#expr) },
                (None, Some(previous)) => quote! { (#previous + 1) },
                (None, None) => quote! { 0 },
            };
            previous = Some(discriminant.clone());
            discriminant
        })
        .collect()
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

fn derive_enum(
    input: &DeriveInput,
    data: &syn::DataEnum,
    mode: CodecMode,
) -> syn::Result<proc_macro2::TokenStream> {
    let repr = parse_enum_repr(input)?;
    let is_unit = data
        .variants
        .iter()
        .all(|variant| matches!(variant.fields, Fields::Unit));
    if is_unit && input.generics.params.is_empty() {
        let variants: Vec<_> = data.variants.iter().map(|variant| &variant.ident).collect();
        return Ok(match mode {
            CodecMode::Write => derive_unit_enum_write(input, &repr),
            CodecMode::Read | CodecMode::ReadSlice => {
                derive_unit_enum_read(input, &repr, &variants, mode)
            }
        });
    }
    derive_data_enum(input, data, &repr, mode)
}

fn derive_unit_enum_read(
    input: &DeriveInput,
    repr: &EnumRepr,
    variants: &[&syn::Ident],
    mode: CodecMode,
) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let ty = &repr.ty;
    let body = |read: proc_macro2::TokenStream| {
        quote! {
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
    };

    if mode == CodecMode::ReadSlice {
        let body = body(repr.read_slice_expr());
        quote! {
            impl<'a> PacketReadSlice<'a> for #name {
                fn read_slice(buf: &mut &'a [u8]) -> Result<Self, std::io::Error> {
                    #body
                }
            }
        }
    } else {
        let body = body(repr.read_expr(&quote! { reader }));
        quote! {
            impl PacketRead for #name {
                fn read<R: std::io::Read>(reader: &mut R) -> Result<Self, std::io::Error> {
                    #body
                }
            }
        }
    }
}

fn derive_unit_enum_write(input: &DeriveInput, repr: &EnumRepr) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let write = repr.write_expr();

    quote! {
        impl PacketWrite for #name {
            fn write<W: std::io::Write>(&self, writer: &mut W) -> Result<(), std::io::Error> {
                #write
            }
        }
    }
}

fn find_other_variant(data: &syn::DataEnum) -> syn::Result<Option<&syn::Ident>> {
    let mut other = None;
    for variant in &data.variants {
        if !check_serial_attributes(&variant.attrs)?.is_other {
            continue;
        }
        if other.is_some() {
            return Err(syn::Error::new(
                variant.span(),
                "Only one variant can be `#[serial(other)]`",
            ));
        }
        if !matches!(&variant.fields, Fields::Unnamed(fields) if fields.unnamed.len() == 1) {
            return Err(syn::Error::new(
                variant.span(),
                "`#[serial(other)]` needs exactly one unnamed field holding the tag",
            ));
        }
        other = Some(&variant.ident);
    }
    Ok(other)
}

fn data_enum_write_body(
    data: &syn::DataEnum,
    repr: &EnumRepr,
    discriminants: &[proc_macro2::TokenStream],
    other: Option<&syn::Ident>,
    redundant: Option<&RedundantTagSpec<'_>>,
) -> syn::Result<proc_macro2::TokenStream> {
    let ty = &repr.ty;
    let arms = data
        .variants
        .iter()
        .zip(discriminants)
        .map(|(variant, discriminant)| {
            let ident = &variant.ident;
            if other == Some(ident) {
                let tag = repr.write_value_stmt(&quote! { *__tag });
                return Ok(quote! {
                    Self::#ident(__tag) => {
                        #tag
                    }
                });
            }
            let codecs = field_codecs(&variant.fields, variant.span(), CodecMode::Write)?;
            let bindings: Vec<_> = codecs
                .iter()
                .map(|codec| format_ident!("__field_{}", codec.label))
                .collect();
            let pattern = match &variant.fields {
                Fields::Named(named) => {
                    let names = named.named.iter().map(|field| &field.ident);
                    quote! { Self::#ident { #(#names: #bindings),* } }
                }
                Fields::Unnamed(_) => quote! { Self::#ident( #(#bindings),* ) },
                Fields::Unit => quote! { Self::#ident },
            };
            let tag = repr.write_value_stmt(&quote! { TAG });
            let redundant_stmt = redundant.map(|r| r.write_stmt(ident)).unwrap_or_default();
            let stmts = codecs
                .iter()
                .zip(&bindings)
                .map(|(codec, binding)| codec.write_stmts(&quote! { #binding }));
            Ok(quote! {
                #pattern => {
                    const TAG: #ty = #discriminant;
                    #tag
                    #redundant_stmt
                    #(#stmts)*
                }
            })
        })
        .collect::<syn::Result<Vec<_>>>()?;
    Ok(quote! {
        match self {
            #(#arms)*
        }
        Ok(())
    })
}

fn data_enum_read_body(
    name: &syn::Ident,
    data: &syn::DataEnum,
    repr: &EnumRepr,
    discriminants: &[proc_macro2::TokenStream],
    other: Option<&syn::Ident>,
    redundant: Option<&RedundantTagSpec<'_>>,
    mode: CodecMode,
) -> syn::Result<proc_macro2::TokenStream> {
    let ty = &repr.ty;
    let read = if mode == CodecMode::ReadSlice {
        repr.read_slice_expr()
    } else {
        repr.read_expr(&quote! { reader })
    };
    let read_redundant = redundant.map(|r| {
        let expr = r.read_expr(mode);
        quote! { let __redundant_tag = #expr; }
    });
    let checks = data
        .variants
        .iter()
        .zip(discriminants)
        .filter(|(variant, _)| other != Some(&variant.ident))
        .map(|(variant, discriminant)| {
            let codecs = field_codecs(&variant.fields, variant.span(), mode)?;
            let ident = &variant.ident;
            let value = construct(&variant.fields, &quote! { Self::#ident }, &codecs, mode);
            let redundant_check = redundant.map(|r| r.check_stmt(ident));
            Ok(quote! {
                {
                    const TAG: #ty = #discriminant;
                    if value == TAG {
                        #redundant_check
                        return Ok(#value);
                    }
                }
            })
        })
        .collect::<syn::Result<Vec<_>>>()?;
    let fallback = other.map_or_else(
        || {
            quote! {
                Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(concat!("Invalid ", stringify!(#name), ": {}"), value),
                ))
            }
        },
        |other| quote! { Ok(Self::#other(value)) },
    );
    Ok(quote! {
        let value = #read;
        #read_redundant
        #(#checks)*
        #fallback
    })
}
fn derive_data_enum(
    input: &DeriveInput,
    data: &syn::DataEnum,
    repr: &EnumRepr,
    mode: CodecMode,
) -> syn::Result<proc_macro2::TokenStream> {
    let serial = check_serial_attributes(&input.attrs)?;
    let redundant = RedundantTagSpec::from_serial(input.ident.span(), &serial)?;
    let discriminants = variant_discriminants(data);
    let other = find_other_variant(data)?;
    let body = if mode == CodecMode::Write {
        data_enum_write_body(data, repr, &discriminants, other, redundant.as_ref())?
    } else {
        data_enum_read_body(
            &input.ident,
            data,
            repr,
            &discriminants,
            other,
            redundant.as_ref(),
            mode,
        )?
    };
    let header = impl_header(input, mode)?;
    let function = codec_fn(mode, &body);
    Ok(quote! {
        #header {
            #function
        }
    })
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
        min_items: None,
        min_length: None,
        max_item_length: None,
        minimum: None,
        maximum: None,
        is_other: false,
        write_with: None,
        redundant_tag: None,
        redundant_as_str: false,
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
                } else if meta.path.is_ident("other") {
                    out.is_other = true;
                    Ok(())
                } else if meta.path.is_ident("write_with") {
                    out.write_with = Some(meta.value()?.parse()?);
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
                } else if meta.path.is_ident("min_items") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.min_items = Some(expr);
                    Ok(())
                } else if meta.path.is_ident("max_item_length") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.max_item_length = Some(expr);
                    Ok(())
                } else if meta.path.is_ident("min_length") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.min_length = Some(expr);
                    Ok(())
                } else if meta.path.is_ident("maximum") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.maximum = Some(expr);
                    Ok(())
                } else if meta.path.is_ident("minimum") {
                    let expr: syn::Expr = meta.value()?.parse()?;
                    out.minimum = Some(expr);
                    Ok(())
                } else if meta.path.is_ident("redundant_tag") {
                    out.redundant_tag = Some(meta.value()?.parse()?);
                    Ok(())
                } else if meta.path.is_ident("redundant_as_str") {
                    out.redundant_as_str = true;
                    Ok(())
                } else {
                    Err(meta.error(
                        "expected `big_endian`, `no_prefix`, `u32_prefix`, `varint`, `max_items = ...`, `max_length = ...`, `min_items = ...`, `min_length = ...`, `max_item_length = ...`, `maximum = ...`, `write_with = ...`, `redundant_tag = ...`, `redundant_as_str` or `other`",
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
