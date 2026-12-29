use crate::wit::utils::{
    PacketType, PacketTypes, RustFilesFinder, collect_fields, extract_doc_comments,
    is_valid_helper_enum, is_valid_helper_struct, translate_enum_to_wit,
};
use heck::ToKebabCase;
use std::{collections::HashSet, fs};
use syn::{Fields, Item};
use wit_encoder::{Interface, Record, Type, TypeDef, TypeDefKind, Variant, VariantCase};

pub(super) const SERVER_STATES: &[(&str, &str)] = &[
    ("config", "Config"),
    ("handshake", "HandShake"),
    ("login", "Login"),
    ("play", "Play"),
    ("status", "Status"),
];
pub(super) const CLIENT_STATES: &[&str] = &["config", "login", "play", "status"];

pub(super) struct Packet {
    pub item: Item,
    pub state: &'static str,
    pub serverbound: bool,
    pub name: String,
    pub helper: bool,
}

#[derive(Default)]
pub(super) struct Packets {
    pub items: Vec<Packet>,
    pub types: PacketTypes,
}

impl Packets {
    pub fn java() -> Self {
        let mut packets = Self::default();
        for &(state, _) in SERVER_STATES {
            packets.read(&format!("java/server/{state}"), state, true, "java_packet");
        }
        for &state in CLIENT_STATES {
            packets.read(&format!("java/client/{state}"), state, false, "java_packet");
        }
        packets.resolve()
    }

    pub fn bedrock() -> Self {
        let mut packets = Self::default();
        packets.read("bedrock/server", "", true, "packet");
        packets.read("bedrock/client", "", false, "packet");
        packets.read("bedrock/network_item.rs", "", false, "packet");
        packets.resolve()
    }

    fn read(&mut self, dir: &str, state: &'static str, serverbound: bool, attr: &str) {
        for path in RustFilesFinder::new(format!("../../crates/pumpkin-protocol/src/{dir}")) {
            let contents =
                fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let parsed =
                syn::parse_file(&contents).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            for mut item in parsed.items {
                if dir.starts_with("bedrock/") && !bedrock_v02(&mut item) {
                    continue;
                }
                // Keep the published plugin view separate from the wire's typed arrays.
                if dir == "bedrock/client"
                    && let Item::Struct(s) = &mut item
                    && s.ident == "CCraftingData"
                {
                    self.items.push(Packet {
                        item: syn::parse_quote! {
                            pub enum BedrockRecipe {
                                Shapeless(BedrockShapelessRecipe),
                                Shaped(BedrockShapedRecipe),
                            }
                        },
                        state,
                        serverbound,
                        name: "bedrock-recipe".into(),
                        helper: true,
                    });
                    s.fields = syn::Fields::Named(syn::parse_quote!({
                        /// Additional shaped and shapeless recipes (or incremental recipes when `clean_recipes` is false).
                        recipes: Vec<BedrockRecipe>,
                        /// Whether previous recipe entries should be cleared and replaced with the full static + dynamic set.
                        clean_recipes: bool,
                    }));
                }
                // Since 26.4.1 the protocol resolves registry IDs to GameRule.
                // The published Java packet record still exposes the string key.
                if dir == "java/server/play"
                    && let Item::Struct(s) = &mut item
                    && s.ident == "GameRuleEntry"
                {
                    for field in &mut s.fields {
                        if let Some(id) = &mut field.ident
                            && id == "game_rule"
                        {
                            *id = syn::parse_quote!(game_rule_key);
                            field.ty = syn::parse_quote!(String);
                        }
                    }
                }
                // The packets now borrow the loaded tags; the published records keep the list.
                if let Item::Struct(s) = &mut item
                    && (s.ident == "CUpdateTags" || s.ident == "CUpdateTagsPlay")
                {
                    for field in &mut s.fields {
                        field.ty = syn::parse_quote!(&'a [pumpkin_data::tag::RegistryKey]);
                    }
                }
                if dir == "java/client/play"
                    && let Item::Struct(s) = &mut item
                    && s.ident == "LightData"
                {
                    specialize_light_data(s);
                }
                let (ident, attrs, is_helper) = match &item {
                    Item::Struct(s) => (&s.ident, &s.attrs, is_valid_helper_struct(s)),
                    Item::Enum(e) => (&e.ident, &e.attrs, is_valid_helper_enum(e)),
                    _ => continue,
                };
                let helper = !attrs.iter().any(|a| a.path().is_ident(attr));
                if helper && !is_helper {
                    continue;
                }
                let mut name = ident.to_string().to_kebab_case();
                if !helper && !matches!(state, "" | "play") {
                    name = format!("{state}-{name}");
                }
                self.items.push(Packet {
                    item,
                    state,
                    serverbound,
                    name,
                    helper,
                });
            }
        }
    }

    fn resolve(mut self) -> Self {
        let names = self.items.iter().map(|p| p.name.clone()).collect();
        let mut resolve_fields = |fields: &Fields| {
            for field in fields {
                self.types
                    .entry(field.ty.clone())
                    .or_insert_with(|| PacketType::resolve(&field.ty, &names));
            }
        };
        for packet in &self.items {
            match &packet.item {
                Item::Struct(s) => resolve_fields(&s.fields),
                Item::Enum(e) => {
                    for variant in &e.variants {
                        resolve_fields(&variant.fields);
                    }
                }
                _ => unreachable!(),
            }
        }
        self
    }

    pub fn render(&self, interface_name: &'static str) -> String {
        let mut interface = Interface::new(interface_name);
        interface.use_type("common", "inexpressible-host-type", None);
        interface.use_type("uuid", "uuid", None);
        interface.use_type("common", "nbt-tree", None);
        let mut serverbound = Variant::empty();
        let mut clientbound = Variant::empty();
        let mut names = HashSet::new();
        for packet in &self.items {
            let name = packet.name.clone();
            assert!(
                names.insert(name.clone()),
                "Encountered duplicate type: {name}"
            );
            let (docs, has_payload) = match &packet.item {
                Item::Struct(s) => {
                    let docs = extract_doc_comments(&s.attrs);
                    let fields = match &s.fields {
                        // WIT 0.2 exposes a single speed and no randomization mode.
                        Fields::Named(fields) if s.ident == "CParticle" => {
                            let fields = fields
                                .named
                                .iter()
                                .filter(|f| f.ident.as_ref().is_some_and(|i| i != "randomization"))
                                .cloned()
                                .map(|mut field| {
                                    if field.ident.as_ref().is_some_and(|i| i == "max_speed") {
                                        field.ty = syn::parse_quote!(f32);
                                    }
                                    field
                                })
                                .collect();
                            collect_fields(&fields, &self.types)
                        }
                        Fields::Named(fields) => collect_fields(&fields.named, &self.types),
                        _ => Vec::new(),
                    };
                    let has_payload = !fields.is_empty();
                    if has_payload {
                        let mut def =
                            TypeDef::new(name.clone(), TypeDefKind::Record(Record::new(fields)));
                        def.set_docs(docs.clone());
                        interface.type_def(def);
                    }
                    (docs, has_payload)
                }
                Item::Enum(e) => {
                    let (main, helpers) = translate_enum_to_wit(e, name.clone(), &self.types);
                    for def in helpers {
                        assert!(
                            names.insert(def.name().to_string()),
                            "Encountered duplicate type: {}",
                            def.name()
                        );
                        interface.type_def(def);
                    }
                    interface.type_def(main);
                    (extract_doc_comments(&e.attrs), true)
                }
                _ => unreachable!(),
            };
            if !packet.helper {
                let mut case = if has_payload {
                    VariantCase::value(name.clone(), Type::named(name))
                } else {
                    VariantCase::empty(name)
                };
                case.set_docs(docs);
                let variant = if packet.serverbound {
                    &mut serverbound
                } else {
                    &mut clientbound
                };
                variant.case(case);
            }
        }
        for (name, mut variant) in [
            ("serverbound-packet", serverbound),
            ("clientbound-packet", clientbound),
        ] {
            variant.case(VariantCase::empty("unknown"));
            interface.type_def(TypeDef::new(name, TypeDefKind::Variant(variant)));
        }
        super::render_interface(interface)
    }
}

// These additions postdate the published packet discriminants. Leaving them out
// of both emitters routes them to the host's Unknown case, keeping raw bytes.
fn bedrock_v02(item: &mut Item) -> bool {
    match item {
        Item::Struct(s) if s.ident == "RecipeUnlockRequirement" => {
            s.fields = Fields::Named(syn::parse_quote!({ context: i32 }));
            true
        }
        Item::Struct(s)
            if s.ident == "BedrockShapedRecipe" || s.ident == "BedrockShapelessRecipe" =>
        {
            for field in &mut s.fields {
                if let Some(id) = &field.ident {
                    if id == "output" {
                        field.ty = syn::parse_quote!(Vec<NetworkItemDescriptor>);
                    } else if id == "uuid" {
                        field.ty = syn::parse_quote!(Uuid);
                    } else if id == "unlock_requirement" {
                        field.ty = syn::parse_quote!(RecipeUnlockRequirement);
                    }
                }
            }
            true
        }
        Item::Struct(s) => !matches!(
            s.ident.to_string().as_str(),
            "CCreakingHeartTrail"
                | "CVibrationSignal"
                | "CCreakingPropertySchema"
                | "CSonicExplosion"
                | "SShowCredits"
                | "BedrockDynamicRecipes"
                | "BedrockPotionMix"
                | "BedrockContainerMix"
                | "BedrockSmithingTransformRecipe"
                | "BedrockSmithingTrimRecipe"
        ),
        Item::Enum(e) if e.ident == "CreakingState" || e.ident == "VibrationTarget" => false,
        Item::Enum(e) if e.ident == "LevelEvent" => {
            e.variants = std::mem::take(&mut e.variants)
                .into_iter()
                .filter(|v| {
                    v.ident != "SoundAmethystResonate" && v.ident != "ParticlesCreakingCrumble"
                })
                .collect();
            true
        }
        _ => true,
    }
}

// LightData became generic for zero-copy chunk encoding. The public packet
// view still uses the default array storage in both Vec<A> fields.
fn specialize_light_data(s: &mut syn::ItemStruct) {
    let Some(param) = s.generics.type_params().next() else {
        return;
    };
    let (_, default) = param
        .default
        .as_ref()
        .expect("LightData requires default storage");
    for field in &mut s.fields {
        if let syn::Type::Path(path) = &mut field.ty
            && let Some(segment) = path.path.segments.last_mut()
            && segment.ident == "Vec"
            && let syn::PathArguments::AngleBracketed(args) = &mut segment.arguments
            && let Some(syn::GenericArgument::Type(ty)) = args.args.first_mut()
            && matches!(ty, syn::Type::Path(t) if t.path.is_ident(&param.ident))
        {
            *ty = default.clone();
        }
    }
    s.generics.params.clear();
}
