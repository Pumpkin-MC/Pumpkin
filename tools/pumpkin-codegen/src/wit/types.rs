//! Translates Rust types to WIT.

use std::collections::HashSet;

use heck::{ToKebabCase, ToPascalCase, ToSnakeCase};
use proc_macro2::Ident;
use quote::{ToTokens, format_ident};
use syn::ext::IdentExt;
use syn::{Attribute, Fields, GenericArgument, ItemEnum, PathArguments, Type};
use wit_encoder::{
    Enum, EnumCase, Field, Record, Type as WitType, TypeDef, TypeDefKind, Variant, VariantCase,
};

use super::protocol::Definitions;

/// Translates types to WIT.
pub struct Translator {
    /// The names of all types that the interface defines.
    defined: HashSet<String>,
}

/// The name of a field in the interface.
fn field_name(field: &Ident) -> String {
    field.unraw().to_string().to_kebab_case()
}

/// The name the bindings have for a field.
pub fn field_ident(field: &Ident) -> Ident {
    let name = field.unraw().to_string().to_snake_case();
    if syn::parse_str::<Ident>(&name).is_ok() {
        format_ident!("{name}")
    } else {
        format_ident!("{name}_")
    }
}

/// The name the bindings have for a type or a case.
pub fn case_ident(name: &str) -> Ident {
    format_ident!("{}", name.to_kebab_case().to_pascal_case())
}

/// A translated type.
struct Translation {
    ty: WitType,
    /// Whether nothing in it had to be replaced by `inexpressible-host-type`.
    complete: bool,
}

impl Translation {
    const fn complete(ty: WitType) -> Self {
        Self { ty, complete: true }
    }

    fn inexpressible() -> Self {
        Self {
            ty: WitType::named("inexpressible-host-type"),
            complete: false,
        }
    }

    fn map(self, wrap: impl FnOnce(WitType) -> WitType) -> Self {
        Self {
            ty: wrap(self.ty),
            complete: self.complete,
        }
    }

    fn tuple(elements: Vec<Self>) -> Self {
        let complete = elements.iter().all(|element| element.complete);
        let elements: Vec<_> = elements.into_iter().map(|element| element.ty).collect();
        Self {
            ty: WitType::tuple(elements),
            complete,
        }
    }
}

impl Translator {
    pub fn new(definitions: &Definitions) -> Self {
        let mut defined = HashSet::new();
        for definition in &definitions.all {
            let name = definition.wit_name().to_kebab_case();
            assert!(
                defined.insert(name.clone()),
                "there are two types named {name}"
            );
        }
        Self { defined }
    }

    /// Whether plugins only get a placeholder for the type.
    pub fn is_inexpressible(&self, ty: &Type) -> bool {
        !self.translate(ty).complete && matches!(self.translate(ty).ty, WitType::Named(_))
    }

    fn translate(&self, ty: &Type) -> Translation {
        match ty {
            Type::Path(path) => self.translate_path(&path.path),
            Type::Reference(reference) => self.translate(&reference.elem),
            Type::Paren(paren) => self.translate(&paren.elem),
            Type::Group(group) => self.translate(&group.elem),
            Type::Slice(slice) => self.translate(&slice.elem).map(WitType::list),
            Type::Array(array) => self.translate(&array.elem).map(WitType::list),
            Type::Tuple(tuple) if tuple.elems.is_empty() => Translation::complete(WitType::String),
            Type::Tuple(tuple) => {
                Translation::tuple(tuple.elems.iter().map(|ty| self.translate(ty)).collect())
            }
            _ => Translation::inexpressible(),
        }
    }

    fn translate_path(&self, path: &syn::Path) -> Translation {
        let segment = path.segments.last().expect("a path is never empty");
        let arguments: Vec<&Type> = match &segment.arguments {
            PathArguments::AngleBracketed(arguments) => arguments
                .args
                .iter()
                .filter_map(|argument| match argument {
                    GenericArgument::Type(ty) => Some(ty),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let name = segment.ident.to_string();
        let ty = match (name.as_str(), arguments.as_slice()) {
            ("Option", [inner]) => return self.translate(inner).map(WitType::option),
            ("Vec", [inner]) => return self.translate(inner).map(WitType::list),
            ("Box" | "Cow" | "NonZero" | "EnumAsStr" | "IdOr", [inner, ..]) => {
                return self.translate(inner);
            }
            ("HashMap", [key, value, ..]) => {
                let entry = Translation::tuple(vec![self.translate(key), self.translate(value)]);
                return entry.map(WitType::list);
            }
            (
                "String" | "TextComponent" | "str" | "Identifier" | "ResourceLocation"
                | "LpVector3d",
                _,
            ) => WitType::String,
            ("Uuid", _) => WitType::named("uuid"),
            ("NbtCompound" | "Nbt", _) => WitType::named("nbt-tree"),
            ("bool", _) => WitType::Bool,
            ("i8", _) => WitType::S8,
            ("u8", _) => WitType::U8,
            ("u16" | "i16" | "i32" | "VarInt" | "u32" | "VarUInt" | "usize" | "u24", _) => {
                WitType::S32
            }
            ("i64" | "u64" | "VarLong" | "VarULong", _) => WitType::S64,
            ("f32", _) => WitType::F32,
            ("f64", _) => WitType::F64,
            // The value type is an enum of the interface.
            ("SyncedActorDataList", _) => WitType::list(WitType::tuple([
                WitType::S32,
                WitType::named("metadata-value"),
            ])),
            ("Bytes" | "BoxedU8Slice" | "ChunkData", _) => WitType::list(WitType::U8),
            ("BitSet" | "Bitset", _) => WitType::list(WitType::S64),
            ("Vector2", _) => WitType::tuple([WitType::F64, WitType::F64]),
            ("Vector3", _) => WitType::tuple([WitType::F64, WitType::F64, WitType::F64]),
            ("BlockPos", _) => WitType::tuple([WitType::S32, WitType::S32, WitType::S32]),
            _ => {
                let name = name.to_kebab_case();
                if self.defined.contains(&name) {
                    WitType::named(name)
                } else if name == "game-rule" {
                    // The enum of `pumpkin-data`, Java sends its name.
                    WitType::String
                } else {
                    return Translation::inexpressible();
                }
            }
        };
        Translation::complete(ty)
    }

    /// The record with these fields, or `None` if there are none.
    pub fn record<'a>(
        &self,
        fields: impl IntoIterator<Item = &'a syn::Field>,
    ) -> Option<TypeDefKind> {
        let fields: Vec<Field> = fields
            .into_iter()
            .filter_map(|field| Some((field.ident.as_ref()?, field)))
            .map(|(name, field)| {
                let translation = self.translate(&field.ty);
                let mut docs = docs(&field.attrs);
                if !translation.complete {
                    let docs = docs.get_or_insert_default();
                    if !docs.is_empty() {
                        docs.push_str("\n\n");
                    }
                    docs.push_str(&warning(&field.ty));
                }
                let mut field = Field::new(field_name(name), translation.ty);
                field.set_docs(docs);
                field
            })
            .collect();
        (!fields.is_empty()).then(|| TypeDefKind::Record(Record::new(fields)))
    }

    /// The type of an enum, after the records of its variants with named fields.
    pub fn enumeration(&self, item: &ItemEnum, name: &str) -> Vec<TypeDef> {
        let mut definitions = Vec::new();
        let is_plain = item
            .variants
            .iter()
            .all(|variant| matches!(variant.fields, Fields::Unit));
        let kind = if is_plain {
            TypeDefKind::Enum(Enum::from_iter(item.variants.iter().map(|variant| {
                let mut case = EnumCase::new(variant.ident.to_string().to_kebab_case());
                case.set_docs(docs(&variant.attrs));
                case
            })))
        } else {
            let cases = item.variants.iter().map(|variant| {
                let case_name = variant.ident.to_string().to_kebab_case();
                let mut docs = docs(&variant.attrs);
                let mut case = match &variant.fields {
                    Fields::Named(fields) => {
                        let record_name = format!("{name}-{case_name}");
                        let record = self.record(&fields.named);
                        let record = record.unwrap_or_else(|| panic!("{record_name} is empty"));
                        let mut record = TypeDef::new(record_name.clone(), record);
                        record.set_docs(Some(format!(
                            "Generated; extracted from variant arm. See `{name}.{case_name}` for details."
                        )));
                        definitions.push(record);
                        VariantCase::value(case_name, WitType::named(record_name))
                    }
                    Fields::Unnamed(fields) if !fields.unnamed.is_empty() => {
                        let mut types = Vec::new();
                        for field in &fields.unnamed {
                            let translation = self.translate(&field.ty);
                            if !translation.complete {
                                let docs = docs.get_or_insert_default();
                                if !docs.is_empty() {
                                    docs.push_str("\n\n");
                                }
                                docs.push_str(&warning(&field.ty));
                            }
                            types.push(translation.ty);
                        }
                        let ty = if types.len() == 1 {
                            types.remove(0)
                        } else {
                            WitType::tuple(types)
                        };
                        VariantCase::value(case_name, ty)
                    }
                    _ => VariantCase::empty(case_name),
                };
                case.set_docs(docs);
                case
            });
            TypeDefKind::Variant(Variant::from(cases.collect::<Vec<_>>()))
        };
        let mut definition = TypeDef::new(name.to_owned(), kind);
        definition.set_docs(docs(&item.attrs));
        definitions.push(definition);
        definitions
    }
}

fn warning(ty: &Type) -> String {
    let ty = ty.to_token_stream();
    format!("WARNING: Could not fully translate type `{ty}` to WIT")
}

/// The text of the doc comments, if there are any.
pub fn docs(attributes: &[Attribute]) -> Option<String> {
    let lines: Vec<String> = attributes
        .iter()
        .filter_map(|attribute| match &attribute.meta {
            syn::Meta::NameValue(meta) if meta.path.is_ident("doc") => match &meta.value {
                syn::Expr::Lit(syn::ExprLit {
                    lit: syn::Lit::Str(text),
                    ..
                }) => {
                    let text = text.value();
                    Some(text.strip_prefix(' ').unwrap_or(&text).to_owned())
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}
