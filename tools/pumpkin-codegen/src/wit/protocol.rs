//! Finds the packets and the types they use in the source code of `pumpkin-protocol`.

use std::path::Path;

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Attribute, Fields, GenericParam, Generics, Ident, Item, Type, Visibility};

use crate::assets::{files_in, read_file};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// Packets that the server receives.
    Server,
    /// Packets that the client receives.
    Client,
}

/// A folder, or a single file, below `src/<protocol>/`.
struct Source {
    path: &'static str,
    /// The connection state of the packets. Bedrock has none.
    state: &'static str,
    side: Side,
    /// The types to take from a file with other content.
    only: Option<&'static [&'static str]>,
}

pub struct Protocol {
    /// The module in `pumpkin-protocol`.
    pub module: &'static str,
    /// The attribute macro that marks a packet.
    attribute: &'static str,
    sources: &'static [Source],
}

const fn java(path: &'static str, state: &'static str, side: Side) -> Source {
    Source {
        path,
        state,
        side,
        only: None,
    }
}

const fn bedrock(path: &'static str, side: Side) -> Source {
    java(path, "", side)
}

pub const JAVA: Protocol = Protocol {
    module: "java",
    attribute: "java_packet",
    sources: &[
        java("server/config", "config", Side::Server),
        java("server/handshake", "handshake", Side::Server),
        java("server/login", "login", Side::Server),
        java("server/play", "play", Side::Server),
        java("server/status", "status", Side::Server),
        java("client/config", "config", Side::Client),
        java("client/login", "login", Side::Client),
        java("client/play", "play", Side::Client),
        java("client/status", "status", Side::Client),
        Source {
            path: "../lib.rs",
            state: "",
            side: Side::Client,
            only: Some(&[
                "KnownPack",
                "Label",
                "Link",
                "LinkType",
                "Players",
                "PositionFlag",
                "Property",
                "Sample",
                "SoundEvent",
                "StatusResponse",
                "Version",
            ]),
        },
    ],
};

pub const BEDROCK: Protocol = Protocol {
    module: "bedrock",
    attribute: "packet",
    sources: &[
        bedrock("server", Side::Server),
        bedrock("client", Side::Client),
        bedrock("network_item.rs", Side::Client),
    ],
};

/// A packet, or a type that packets use.
pub struct Definition {
    pub item: Item,
    pub is_packet: bool,
    pub state: &'static str,
    pub side: Side,
    /// The module of `pumpkin-protocol` that exports it.
    pub module: TokenStream,
}

impl Definition {
    pub fn ident(&self) -> &Ident {
        match &self.item {
            Item::Struct(item) => &item.ident,
            Item::Enum(item) => &item.ident,
            _ => unreachable!("only structs and enums are collected"),
        }
    }

    /// The name in the interface. Packets outside of the play state start with their state,
    /// because some names exist in more than one.
    pub fn wit_name(&self) -> String {
        let name = self.ident();
        if self.is_packet && !matches!(self.state, "" | "play") {
            format!("{}_{name}", self.state)
        } else {
            name.to_string()
        }
    }
}

pub struct Definitions {
    pub protocol: &'static Protocol,
    pub all: Vec<Definition>,
}

impl Definitions {
    pub fn packets(&self, side: Side) -> impl Iterator<Item = &Definition> {
        let is_match = move |item: &&Definition| item.is_packet && item.side == side;
        self.all.iter().filter(is_match)
    }
}

impl Protocol {
    pub fn read(&'static self) -> Definitions {
        let root = Path::new("../../crates/pumpkin-protocol/src").join(self.module);
        let mut all = Vec::new();
        for source in self.sources {
            let path = root.join(source.path);
            let files = if path.is_dir() {
                let files = files_in(&path, "rs").into_iter().map(|file| file.path);
                files.filter(|file| !file.ends_with("mod.rs")).collect()
            } else {
                vec![path]
            };
            let protocol = format_ident!("{}", self.module);
            let folder = if source.path == "../lib.rs" {
                quote! { pumpkin_protocol }
            } else if source.path.ends_with(".rs") {
                quote! { #protocol }
            } else {
                let modules = source.path.split('/').map(|name| format_ident!("{name}"));
                quote! { #protocol #(::#modules)* }
            };
            // The files of Java are private modules, the folders export their items.
            let has_public_files = self.module == "bedrock";
            for file in files {
                let code = String::from_utf8(read_file(&file)).expect("source code is UTF-8");
                let module = if has_public_files {
                    let file = file.file_stem().expect("it is a file").to_string_lossy();
                    let file = format_ident!("{file}");
                    quote! { #folder::#file }
                } else {
                    folder.clone()
                };
                let code = syn::parse_file(&code)
                    .unwrap_or_else(|error| panic!("failed to parse {}: {error}", file.display()));
                all.extend(code.items.into_iter().filter_map(|item| {
                    let (item, is_packet) = self.definition(item)?;
                    // The folders export every packet, but not every other type.
                    let module = if is_packet { &folder } else { &module };
                    let definition = Definition {
                        item,
                        is_packet,
                        state: source.state,
                        side: source.side,
                        module: module.clone(),
                    };
                    let name = definition.ident().to_string();
                    let is_wanted = source.only.is_none_or(|only| only.contains(&name.as_str()));
                    is_wanted.then_some(definition)
                }));
            }
        }
        Definitions {
            protocol: self,
            all,
        }
    }

    /// The item and whether it is a packet, if it can be part of the interface.
    fn definition(&self, item: Item) -> Option<(Item, bool)> {
        let is_packet =
            |attributes: &[Attribute]| attributes.iter().any(|a| a.path().is_ident(self.attribute));
        match item {
            Item::Struct(mut item) => {
                let is_packet = is_packet(&item.attrs);
                let is_helper = matches!(item.vis, Visibility::Public(_))
                    && matches!(item.fields, Fields::Named(_))
                    && use_default_types(&mut item.generics, &mut item.fields);
                (is_packet || is_helper).then_some((Item::Struct(item), is_packet))
            }
            Item::Enum(item) => {
                let is_packet = is_packet(&item.attrs);
                let is_helper = matches!(item.vis, Visibility::Public(_))
                    && item.generics.type_params().next().is_none()
                    && item.generics.const_params().next().is_none();
                (is_packet || is_helper).then_some((Item::Enum(item), is_packet))
            }
            _ => None,
        }
    }
}

/// Replaces type parameters by their defaults. Returns whether every parameter had one.
fn use_default_types(generics: &mut Generics, fields: &mut Fields) -> bool {
    let mut defaults = Vec::new();
    for parameter in &generics.params {
        match parameter {
            GenericParam::Lifetime(_) => {}
            GenericParam::Type(parameter) => match &parameter.default {
                Some((_, default)) => defaults.push((parameter.ident.clone(), default.clone())),
                None => return false,
            },
            GenericParam::Const(_) => return false,
        }
    }
    for field in fields.iter_mut() {
        for (parameter, default) in &defaults {
            replace_type(&mut field.ty, parameter, default);
        }
    }
    true
}

fn replace_type(ty: &mut Type, parameter: &Ident, replacement: &Type) {
    let Type::Path(path) = ty else { return };
    if path.path.is_ident(parameter) {
        *ty = replacement.clone();
        return;
    }
    for segment in &mut path.path.segments {
        if let syn::PathArguments::AngleBracketed(arguments) = &mut segment.arguments {
            for argument in &mut arguments.args {
                if let syn::GenericArgument::Type(ty) = argument {
                    replace_type(ty, parameter, replacement);
                }
            }
        }
    }
}
