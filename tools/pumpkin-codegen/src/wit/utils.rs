use heck::ToKebabCase;
pub(super) use pumpkin_api_compiler::extract_doc_comments;
use quote::ToTokens;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use syn::{Fields, GenericArgument, PathArguments, Type, TypePath};
use wit_encoder::{
    Enum, EnumCase, Field, Record, Type as WitType, TypeDef, TypeDefKind, Variant, VariantCase,
};

pub type PacketTypes = HashMap<Type, PacketType>;

/// The wire representation alone loses information needed by the Rust adapter.
/// For example, `Bytes`, `Box<[u8]>` and `&[u8]` all project to `list<u8>`.
pub struct PacketType {
    wit: WitType,
    supported: bool,
    pub ident: String,
    pub borrowed: bool,
    pub slice: bool,
}

impl PacketType {
    pub fn resolve(ty: &Type, defined_types: &HashSet<String>) -> Self {
        let mut base = ty;
        let borrowed = matches!(base, Type::Reference(_));
        let mut depth = 0;
        loop {
            match base {
                Type::Reference(r) => base = &r.elem,
                Type::Slice(s) => {
                    depth += 1;
                    base = &s.elem;
                }
                _ => break,
            }
        }
        let mut ident = String::new();
        let (mut wit, supported) = match base {
            Type::Path(TypePath { path, .. }) => {
                let segment = path.segments.last().unwrap();
                ident = segment.ident.to_string();
                if ident == "Box"
                    && let PathArguments::AngleBracketed(args) = &segment.arguments
                    && let Some(GenericArgument::Type(Type::Slice(s))) = args.args.first()
                    && let Type::Path(inner) = &*s.elem
                    && inner
                        .path
                        .segments
                        .last()
                        .is_some_and(|part| part.ident == "u8")
                {
                    ident = "BoxedU8Slice".into();
                }
                named_type(&ident, segment, defined_types)
            }
            _ => map_type(base, defined_types),
        };
        for _ in 0..depth {
            wit = WitType::list(wit);
        }
        Self {
            wit,
            supported,
            ident,
            borrowed,
            slice: depth > 0,
        }
    }

    fn wire(&self) -> (WitType, bool) {
        (self.wit.clone(), self.supported)
    }
}

fn named_type(
    ident_str: &str,
    last_segment: &syn::PathSegment,
    defined_types: &HashSet<String>,
) -> (WitType, bool) {
    match ident_str {
        "String" | "TextComponent" | "str" | "Identifier" | "ResourceLocation" | "LpVector3d" => {
            (WitType::String, true)
        }
        "Uuid" => (WitType::Named("uuid".into()), true),
        "i32" | "VarInt" | "u32" | "VarUInt" | "usize" | "u24" => (WitType::S32, true),
        "i64" | "u64" | "VarLong" | "VarULong" => (WitType::S64, true),
        "bool" => (WitType::Bool, true),
        "f32" => (WitType::F32, true),
        "f64" => (WitType::F64, true),
        "u8" => (WitType::U8, true),
        "i8" => (WitType::S8, true),
        "u16" | "i16" => (WitType::S32, true),
        "Bytes" | "BoxedU8Slice" | "ChunkData" => (WitType::list(WitType::U8), true),
        "BitSet" | "Bitset" => (WitType::list(WitType::S64), true),
        "NbtCompound" | "Nbt" => (WitType::Named("nbt-tree".into()), true),
        "Option" | "Vec" | "Box" | "Cow" | "NonZero" | "EnumAsStr" | "IdOr" => {
            if let PathArguments::AngleBracketed(args) = &last_segment.arguments
                && let Some(inner_ty) = args.args.iter().find_map(|arg| match arg {
                    GenericArgument::Type(ty) => Some(ty),
                    _ => None,
                })
            {
                let (inner, ok) = map_type(inner_ty, defined_types);
                return (
                    match ident_str {
                        "Option" => WitType::option(inner),
                        "Vec" => WitType::list(inner),
                        _ => inner,
                    },
                    ok,
                );
            }
            (WitType::Named("inexpressible-host-type".into()), false)
        }
        "HashMap" => {
            if let PathArguments::AngleBracketed(args) = &last_segment.arguments {
                let type_args: Vec<_> = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        GenericArgument::Type(t) => Some(t),
                        _ => None,
                    })
                    .collect();
                if type_args.len() == 2 {
                    let (t0, ok0) = map_type(type_args[0], defined_types);
                    let (t1, ok1) = map_type(type_args[1], defined_types);
                    return (WitType::list(WitType::tuple(vec![t0, t1])), ok0 && ok1);
                }
            }
            (WitType::Named("inexpressible-host-type".into()), false)
        }
        "Vector3" | "BlockPos" => {
            if ident_str == "Vector3" {
                (
                    WitType::tuple(vec![WitType::F64, WitType::F64, WitType::F64]),
                    true,
                )
            } else {
                (
                    WitType::tuple(vec![WitType::S32, WitType::S32, WitType::S32]),
                    true,
                )
            }
        }
        "Vector2" => (WitType::tuple(vec![WitType::F64, WitType::F64]), true),
        _ => {
            let kebab = ident_str.to_kebab_case();
            if defined_types.contains(&kebab) {
                (WitType::named(kebab), true)
            } else {
                (WitType::Named("inexpressible-host-type".into()), false)
            }
        }
    }
}

fn map_type(ty: &Type, defined_types: &HashSet<String>) -> (WitType, bool) {
    match ty {
        Type::Path(p) => {
            let segment = p.path.segments.last().unwrap();
            named_type(&segment.ident.to_string(), segment, defined_types)
        }
        Type::Reference(tr) => map_type(&tr.elem, defined_types),
        Type::Slice(syn::TypeSlice { elem, .. }) | Type::Array(syn::TypeArray { elem, .. }) => {
            let (inner, ok) = map_type(elem, defined_types);
            (WitType::list(inner), ok)
        }
        Type::Tuple(tt) => {
            if tt.elems.is_empty() {
                (WitType::String, true)
            } else {
                let mut elems = Vec::with_capacity(tt.elems.len());
                let mut all_ok = true;
                for e in &tt.elems {
                    let (mapped, ok) = map_type(e, defined_types);
                    elems.push(mapped);
                    all_ok &= ok;
                }
                (WitType::tuple(elems), all_ok)
            }
        }
        Type::Paren(tp) => map_type(&tp.elem, defined_types),
        Type::Group(tg) => map_type(&tg.elem, defined_types),
        _ => (WitType::Named("inexpressible-host-type".into()), false),
    }
}

pub fn collect_fields(
    named_fields: &syn::punctuated::Punctuated<syn::Field, syn::token::Comma>,
    types: &PacketTypes,
) -> Vec<Field> {
    named_fields
        .into_iter()
        .map(|field| {
            let field_name = field.ident.as_ref().unwrap().to_string().to_kebab_case();
            let (field_type, is_ok) = types[&field.ty].wire();

            let mut docs = extract_doc_comments(&field.attrs);
            if !is_ok {
                docs = Some(format!(
                    "{}WARNING: Could not fully translate type `{}` to WIT",
                    docs.map_or_default(|str| str + &"\n\n"),
                    field.ty.to_token_stream()
                ));
            }

            let mut wit_field = Field::new(field_name, field_type);
            wit_field.set_docs(docs);
            wit_field
        })
        .collect()
}

pub fn translate_enum_to_wit(
    e: &syn::ItemEnum,
    enum_wit_name: String,
    types: &PacketTypes,
) -> (TypeDef, Vec<TypeDef>) {
    let case_names = e
        .variants
        .iter()
        .map(|v| v.ident.to_string().to_kebab_case())
        .collect::<Vec<_>>();

    if e.variants.iter().all(|v| matches!(v.fields, Fields::Unit)) {
        let mut main_def = TypeDef::new(
            enum_wit_name,
            TypeDefKind::Enum(Enum::from_iter(
                e.variants
                    .iter()
                    .zip(case_names.into_iter())
                    .map(|(v, name)| {
                        let mut case = EnumCase::new(name);
                        case.set_docs(extract_doc_comments(&v.attrs));
                        case
                    }),
            )),
        );

        main_def.set_docs(extract_doc_comments(&e.attrs));

        (main_def, Vec::new())
    } else {
        let helper_types = e
            .variants
            .iter()
            .zip(case_names.iter())
            .filter_map(|(v, name)| match &v.fields {
                Fields::Named(fields) => Some((fields, name)),
                _ => None,
            })
            .map(|(fields, name)| {
                let fields_list = collect_fields(&fields.named, types);
                let mut def = TypeDef::new(
                    format!("{enum_wit_name}-{name}"),
                    TypeDefKind::Record(Record::new(fields_list)),
                );
                def.set_docs(Some(format!(
                    "Generated; extracted from variant arm. See `{enum_wit_name}.{name}` for details."
                )));
                def
            })
            .collect::<Vec<_>>();

        let case_fields = e
            .variants
            .iter()
            .zip(case_names.into_iter())
            .map(|(v, variant_wit_name)| {
                let (mut case, warning) = match &v.fields {
                    Fields::Named(_) => {
                        let sub_record_name = format!("{}-{}", enum_wit_name, variant_wit_name);

                        (
                            VariantCase::value(variant_wit_name, WitType::named(sub_record_name)),
                            None,
                        )
                    }
                    Fields::Unnamed(fields) => match fields.unnamed.len() {
                        0 => (VariantCase::empty(variant_wit_name), None),
                        1 => {
                            let (ty, is_ok) = types[&fields.unnamed[0].ty].wire();
                            let warning = (!is_ok).then(|| {
                                format!(
                                    "WARNING: Could not fully translate type `{}` to WIT",
                                    fields.unnamed[0].ty.to_token_stream()
                                )
                            });
                            let case = VariantCase::value(variant_wit_name, ty);
                            (case, warning)
                        }
                        _ => {
                            let types: Vec<_> =
                                fields.unnamed.iter().map(|f| types[&f.ty].wire()).collect();
                            let warning = types.iter().any(|(_, is_ok)| !is_ok).then(|| {
                                format!(
                                    "WARNING: Could not fully translate some types to WIT: {}",
                                    fields
                                        .unnamed
                                        .iter()
                                        .zip(types.iter())
                                        .filter(|(_, (_, is_ok))| !is_ok)
                                        .map(|(rust, _)| rust.to_token_stream().to_string())
                                        .fold(String::new(), |accum, str| accum + "\n - " + &str)
                                )
                            });
                            let case = VariantCase::value(
                                variant_wit_name,
                                WitType::tuple(types.into_iter().map(|(t, _)| t)),
                            );
                            (case, warning)
                        }
                    },
                    Fields::Unit => (VariantCase::empty(variant_wit_name), None),
                };

                case.set_docs(
                    extract_doc_comments(&v.attrs)
                        .map(|str| {
                            if let Some(warning) = &warning {
                                str + &warning
                            } else {
                                str
                            }
                        })
                        .or(warning),
                );
                case
            })
            .collect::<Vec<_>>();

        let mut main_def = TypeDef::new(
            enum_wit_name.clone(),
            TypeDefKind::Variant(Variant::from(case_fields)),
        );
        main_def.set_docs(extract_doc_comments(&e.attrs));
        (main_def, helper_types)
    }
}

pub fn is_valid_helper_struct(s: &syn::ItemStruct) -> bool {
    matches!(s.vis, syn::Visibility::Public(_))
        && matches!(s.fields, Fields::Named(_))
        && s.generics.type_params().next().is_none()
        && s.generics.const_params().next().is_none()
}

pub fn is_valid_helper_enum(e: &syn::ItemEnum) -> bool {
    matches!(e.vis, syn::Visibility::Public(_))
        && e.generics.type_params().next().is_none()
        && e.generics.const_params().next().is_none()
}

pub struct RustFilesFinder {
    stack: Vec<PathBuf>,
}

impl RustFilesFinder {
    pub fn new(root: impl AsRef<Path>) -> Self {
        assert!(
            root.as_ref().exists(),
            "Missing packet input {}",
            root.as_ref().display()
        );
        Self {
            stack: vec![root.as_ref().to_path_buf()],
        }
    }
}

impl Iterator for RustFilesFinder {
    type Item = PathBuf;

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(path) = self.stack.pop() {
            if path.is_dir() {
                let entries =
                    fs::read_dir(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                let mut paths = entries
                    .map(|e| e.expect("Failed to read packet directory entry").path())
                    .collect::<Vec<_>>();
                paths.sort();
                self.stack.extend(paths.into_iter().rev());
            } else if path.is_file()
                && path.extension().is_some_and(|ext| ext == "rs")
                && path.file_name().is_some_and(|name| name != "mod.rs")
            {
                return Some(path);
            }
        }
        None
    }
}
