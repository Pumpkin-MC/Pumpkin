use crate::assets::{read_bytes, read_json};
use crate::names;
use heck::{ToShoutySnakeCase, ToUpperCamelCase};
use proc_macro2::{Literal, Span, TokenStream};
use pumpkin_nbt::deserializer::{NbtReadHelper, NbtReadHelperBedrock};
use pumpkin_util::math::{experience::Experience, vector3::Vector3};
use quote::{ToTokens, format_ident, quote};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    io::{Cursor, Read, Seek, SeekFrom},
    panic,
};
use syn::{Ident, LitInt, LitStr};

use crate::block::bitsets::{Bitset, gen_u16_bitset};

/// Converts a sparse index-value list into a dense array, filling gaps with `None` tokens.
///
/// # Arguments
/// – `array` – pairs of `(index, value)` where `index` is the position in the output array.
fn fill_array<T: Clone + ToTokens>(array: Vec<(u16, T)>) -> Vec<TokenStream> {
    let max_index = array.iter().map(|(index, _)| index).max().unwrap();
    let mut raw_id_from_state_id_ordered = vec![quote! { None }; (max_index + 1) as usize];

    for (state_id, id_lit) in array {
        raw_id_from_state_id_ordered[state_id as usize] = quote! { #id_lit };
    }

    raw_id_from_state_id_ordered
}

/// Converts a block registry name into the SCREAMING_SNAKE_CASE constant identifier.
///
/// # Arguments
/// – `block` – the lowercase registry name (e.g., `"stone_slab"`).
fn const_block_name_from_block_name(block: &str) -> String {
    block.to_shouty_snake_case()
}

/// Derives the UpperCamelCase struct name for a block-property group from a derived base name.
///
/// # Arguments
/// – `name` – a base name such as `"oak_slab_like"` which is converted to e.g., `"OakSlabLikeProperties"`.
fn property_group_name_from_derived_name(name: &str) -> String {
    format!("{name}_properties").to_upper_camel_case()
}

fn common_suffix_group_alias(blocks: &[(String, u16)]) -> Option<String> {
    if blocks.is_empty() {
        return None;
    }
    let token_lists: Vec<Vec<&str>> = blocks
        .iter()
        .map(|(name, _)| name.split('_').collect())
        .collect();

    let first = &token_lists[0];
    let mut common_suffix_len = 0;

    for i in 1..=first.len() {
        let candidate_suffix = &first[first.len() - i..];
        let all_match = token_lists
            .iter()
            .all(|tokens| tokens.len() >= i && &tokens[tokens.len() - i..] == candidate_suffix);
        if all_match {
            common_suffix_len = i;
        } else {
            break;
        }
    }

    if common_suffix_len > 0 {
        let suffix_tokens = &first[first.len() - common_suffix_len..];
        let suffix_str = suffix_tokens.join("_");
        Some(format!("{suffix_str}_properties").to_upper_camel_case())
    } else {
        None
    }
}

/// Discriminates between the runtime representations of a block property.
enum PropertyType {
    /// The property is a simple boolean (`true`/`false`).
    Bool,
    /// The property is an integer with an inclusive range.
    Int { min: u8, max: u8 },
    /// The property is an enum with a generated Rust type identified by `name`.
    Enum {
        name: String,
        values: Vec<String>,
        prop_variant_name: String,
        canonical_enum_name: String,
        shared_none_variants: Vec<(String, String)>,
    },
}

impl PropertyType {
    fn variant_count(&self) -> u16 {
        match self {
            Self::Bool => 2,
            Self::Int { min, max } => u16::from(max - min) + 1,
            Self::Enum { values, .. } => values.len() as u16,
        }
    }

    // slot values, same mapping as to_props
    fn value_tokens(&self, key: &Ident) -> Vec<TokenStream> {
        match self {
            Self::Bool => vec![
                quote! { Property::#key(true) },
                quote! { Property::#key(false) },
            ],
            Self::Int { min, max } => (*min..=*max)
                .map(|value| quote! { Property::#key(#value) })
                .collect(),
            Self::Enum {
                values,
                prop_variant_name,
                canonical_enum_name,
                ..
            } => {
                let variant = Ident::new(prop_variant_name, Span::call_site());
                let canonical = Ident::new(canonical_enum_name, Span::call_site());
                values
                    .iter()
                    .map(|value| {
                        let value = Ident::new(&value.to_upper_camel_case(), Span::call_site());
                        quote! { Property::#variant(#canonical::#value) }
                    })
                    .collect()
            }
        }
    }
}

/// Maps a single block-property field to its Rust type representation.
struct PropertyVariantMapping {
    /// The serialized property name as it appears in JSON (e.g., `"facing"`).
    original_name: String,
    /// The Rust type used to represent this property in the generated code.
    property_type: PropertyType,
}

/// Accumulated data for a group of blocks that share the same set of block properties.
struct PropertyCollectionData {
    /// The ordered list of property-to-type mappings that form the generated struct fields.
    variant_mappings: Vec<PropertyVariantMapping>,
    /// All blocks (by name and numeric ID) that belong to this property group.
    blocks: Vec<(String, u16)>,
}

impl PropertyCollectionData {
    /// Registers an additional block that shares this property group.
    ///
    /// # Arguments
    /// – `block_name` – the registry name of the block.
    /// – `block_id` – the numeric block ID.
    pub fn add_block(&mut self, block_name: String, block_id: u16) {
        self.blocks.push((block_name, block_id));
    }

    /// Creates a new `PropertyCollectionData` from an ordered list of property mappings with no blocks yet registered.
    ///
    /// # Arguments
    /// – `variant_mappings` – the property-to-type mappings for this group.
    pub const fn from_mappings(variant_mappings: Vec<PropertyVariantMapping>) -> Self {
        Self {
            variant_mappings,
            blocks: Vec::new(),
        }
    }

    /// Derives the base name for this property group from the first registered block.
    pub fn derive_name(&self) -> String {
        format!("{}_like", self.blocks[0].0)
    }
}

/// Deserialized representation of a single block property enum, used to emit the Rust enum definition.
#[derive(Deserialize, Clone, Debug)]
pub struct PropertyStruct {
    /// The UpperCamelCase name used for the generated Rust enum (e.g., `"Facing"`).
    pub name: String,
    /// The ordered list of variant value strings (e.g., `["north", "south", ...]`).
    pub values: Vec<String>,
}

impl ToTokens for PropertyStruct {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        if self.values[0] == "true" && self.values[1] == "false" {
            return;
        }

        let name = Ident::new(&self.name, Span::call_site());
        let count = self.values.len();
        let variant_count = count as u16;

        let is_number_values = !self.values.is_empty()
            && self.values.iter().all(|v| v.starts_with('L'))
            && self.values.iter().any(|v| v == "L1");

        let mut variants = Vec::with_capacity(count);
        let mut literals = Vec::with_capacity(count);
        let mut indices = Vec::with_capacity(count);

        for (i, raw_value) in self.values.iter().enumerate() {
            let ident = Ident::new(&raw_value.to_upper_camel_case(), Span::call_site());

            let literal_str = if is_number_values {
                raw_value.strip_prefix('L').unwrap_or(raw_value)
            } else {
                raw_value.as_str()
            };

            variants.push(ident);
            literals.push(literal_str);
            indices.push(i as u16);
        }
        tokens.extend(quote! {
            #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
            pub enum #name {
                #(#variants),*
            }

            impl #name {
                #[must_use]
                pub const fn to_value(&self) -> &'static str {
                    match self {
                        #(Self::#variants => #literals),*
                    }
                }
            }

            impl EnumVariants for #name {
                fn variant_count() -> u16 {
                    #variant_count
                }

                fn to_index(&self) -> u16 {
                    match self {
                        #(Self::#variants => #indices),*
                    }
                }

                fn from_index(index: u16) -> Self {
                    match index {
                        #(#indices => Self::#variants,)*
                        _ => panic!("Invalid index: {index}"),
                    }
                }

                fn to_value(&self) -> &'static str {
                    self.to_value()
                }

                fn from_value(value: &str) -> Self {
                    match value {
                        #(#literals => Self::#variants),*,
                        _ => panic!("Invalid value: {value}"),
                    }
                }
            }
        });
    }
}

/// Code-generation wrapper that emits the full `BlockProperties` impl for one property group.
struct BlockPropertyStruct {
    /// The property group data used to generate the struct and its trait implementation.
    data: PropertyCollectionData,
    /// Type aliases for this property struct.
    aliases: Vec<Ident>,
}

impl ToTokens for BlockPropertyStruct {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let struct_name = property_group_name_from_derived_name(&self.data.derive_name());
        let name = Ident::new(&struct_name, Span::call_site());

        // Strukturfelder generieren
        let fields = self.data.variant_mappings.iter().map(|entry| {
            let key = Ident::new_raw(&entry.original_name, Span::call_site());
            match &entry.property_type {
                PropertyType::Bool => quote! { pub #key: bool },
                PropertyType::Int { .. } => quote! { pub #key: u8 },
                PropertyType::Enum { name, .. } => {
                    let value = Ident::new(name, Span::call_site());
                    quote! { pub #key: #value }
                }
            }
        });

        let block_ids = self.data.blocks.iter().map(|(name, _)| {
            Ident::new(&const_block_name_from_block_name(name), Span::call_site())
        });

        let mut stride = 1u16;
        let mut to_index_logic = Vec::new();
        for entry in self.data.variant_mappings.iter().rev() {
            let field = Ident::new_raw(&entry.original_name, Span::call_site());
            let value = match &entry.property_type {
                PropertyType::Bool => quote! { u16::from(!self.#field) },
                PropertyType::Int { min, .. } if *min > 0 => {
                    quote! { u16::from(self.#field - #min) }
                }
                PropertyType::Int { .. } => quote! { u16::from(self.#field) },
                PropertyType::Enum { .. } => quote! { self.#field.to_index() },
            };
            to_index_logic.push(if stride == 1 {
                value
            } else {
                quote! { #value * #stride }
            });
            stride *= entry.property_type.variant_count();
        }

        let from_index_body = self
            .data
            .variant_mappings
            .iter()
            .rev()
            .map(|entry| {
                let field_name = Ident::new_raw(&entry.original_name, Span::call_site());
                match &entry.property_type {
                    PropertyType::Bool => quote! {
                        #field_name: {
                            let value = index % 2;
                            index /= 2;
                            value == 0
                        }
                    },
                    PropertyType::Int { min, max } => {
                        let count = (max - min + 1) as u16;
                        let val = if *min > 0 {
                            quote! { value + #min }
                        } else {
                            quote! {value}
                        };
                        quote! {
                            #field_name: {
                                let value = (index % #count) as u8;
                                index /= #count;
                                #val
                            }
                        }
                    }
                    PropertyType::Enum { name, .. } => {
                        let enum_ident = Ident::new(name, Span::call_site());
                        quote! {
                            #field_name: {
                                let value = index % #enum_ident::variant_count();
                                index /= #enum_ident::variant_count();
                                #enum_ident::from_index(value)
                            }
                        }
                    }
                }
            })
            .collect::<Vec<_>>();

        let to_props_entries = self.data.variant_mappings.iter().map(|entry| {
            let key_variant = Ident::new(
                &entry.original_name.to_upper_camel_case(),
                Span::call_site(),
            );
            let field = Ident::new_raw(&entry.original_name, Span::call_site());
            match &entry.property_type {
                PropertyType::Bool | PropertyType::Int { .. } => quote! {
                    Property::#key_variant(self.#field)
                },
                PropertyType::Enum {
                    name,
                    values,
                    prop_variant_name,
                    canonical_enum_name,
                    ..
                } => {
                    let prop_var_ident = Ident::new(prop_variant_name, Span::call_site());
                    if name == canonical_enum_name {
                        quote! { Property::#prop_var_ident(self.#field) }
                    } else {
                        let enum_ident = Ident::new(name, Span::call_site());
                        let canon_ident = Ident::new(canonical_enum_name, Span::call_site());
                        let val_idents: Vec<Ident> = values
                            .iter()
                            .map(|v| Ident::new(&v.to_upper_camel_case(), Span::call_site()))
                            .collect();
                        quote! {
                            Property::#prop_var_ident(match self.#field {
                                #(#enum_ident::#val_idents => #canon_ident::#val_idents),*
                            })
                        }
                    }
                }
            }
        });

        let mut from_props_arms = Vec::new();
        for entry in &self.data.variant_mappings {
            let key_variant = Ident::new(
                &entry.original_name.to_upper_camel_case(),
                Span::call_site(),
            );
            let field_name = Ident::new_raw(&entry.original_name, Span::call_site());
            match &entry.property_type {
                PropertyType::Bool => {
                    from_props_arms.push(quote! {
                        Property::#key_variant(value) => block_props.#field_name = *value,
                    });
                }
                PropertyType::Int { min, max } => {
                    if *min == 0 {
                        from_props_arms.push(quote! {
                            Property::#key_variant(value) => {
                                block_props.#field_name = if *value <= #max { *value } else { 0 };
                            }
                        });
                    } else {
                        from_props_arms.push(quote! {
                            Property::#key_variant(value) => {
                                block_props.#field_name = if *value >= #min && *value <= #max { *value } else { #min };
                            }
                        });
                    }
                }
                PropertyType::Enum {
                    name,
                    values,
                    prop_variant_name,
                    canonical_enum_name,
                    shared_none_variants,
                } => {
                    let prop_var_ident = Ident::new(prop_variant_name, Span::call_site());
                    let enum_ident = Ident::new(name, Span::call_site());
                    if name == canonical_enum_name {
                        from_props_arms.push(quote! {
                            Property::#prop_var_ident(value) => block_props.#field_name = *value,
                        });
                        for (other_prop_var, other_enum) in shared_none_variants {
                            let other_prop_var_ident =
                                Ident::new(other_prop_var, Span::call_site());
                            let other_enum_ident = Ident::new(other_enum, Span::call_site());
                            from_props_arms.push(quote! {
                                Property::#other_prop_var_ident(#other_enum_ident::None) => {
                                    block_props.#field_name = #enum_ident::None;
                                }
                            });
                        }
                    } else {
                        let canon_ident = Ident::new(canonical_enum_name, Span::call_site());
                        let val_idents: Vec<Ident> = values
                            .iter()
                            .map(|v| Ident::new(&v.to_upper_camel_case(), Span::call_site()))
                            .collect();
                        from_props_arms.push(quote! {
                            Property::#prop_var_ident(value) => match *value {
                                #(#canon_ident::#val_idents => block_props.#field_name = #enum_ident::#val_idents,)*
                                _ => {}
                            },
                        });
                    }
                }
            }
        }

        let aliases = self.aliases.iter().map(|alias| {
            quote! { pub type #alias = #name; }
        });

        tokens.extend(quote! {
            #[derive(Clone, Copy, Eq, PartialEq)]
            pub struct #name {
                #(#fields),*
            }

            #(#aliases)*

            impl #name {
                #[inline]
                #[must_use]
                pub fn from_index(mut index: u16) -> Self {
                    Self {
                        #(#from_index_body),*
                    }
                }

                #[inline]
                #[must_use]
                pub fn from_state_id(id: BlockStateId) -> Self {
                    let block = Block::from_state_id(id);
                    let min_id = block.states[0].id.as_u16();
                    Self::from_index(id.as_u16() - min_id)
                }

                #[inline]
                #[must_use]
                pub fn to_state_id(&self, block: &Block) -> BlockStateId {
                    <Self as BlockProperties>::to_state_id(self, block)
                }

                #[inline]
                #[must_use]
                pub fn default(block: &Block) -> Self {
                    <Self as BlockProperties>::default(block)
                }
            }

            impl BlockProperties for #name {
               fn to_index(&self) -> u16 {
                    #(#to_index_logic)+*
                }

                #[allow(unused_assignments)]
                fn from_index(index: u16) -> Self {
                    Self::from_index(index)
                }

                #[inline]
                #[allow(clippy::manual_range_patterns)]
                fn handles_block_id(block_id: BlockId) -> bool where Self: Sized {
                    matches!(block_id, #(BlockId::#block_ids)|*)
                }

                fn to_state_id(&self, block: &Block) -> BlockStateId {
                    debug_assert!(
                        Self::handles_block_id(block.id),
                        "{} is not a valid block for {}", block.name, #struct_name
                    );
                    block.states[self.to_index() as usize].id
                }

                fn from_state_id(id: BlockStateId, block: &Block) -> Self {
                    debug_assert!(
                        Self::handles_block_id(block.id),
                        "{} is not a valid block for {}", block.name, #struct_name
                    );

                    let min_id = block.states[0].id.as_u16();
                    let max_id = block.states.last().map(|s| s.id.as_u16()).unwrap_or(min_id);

                    if (min_id..=max_id).contains(&id.as_u16()) {
                        Self::from_index(id.as_u16() - min_id)
                    } else {
                        #[cfg(debug_assertions)]
                        panic!("State ID {} does not exist for {}", id, block.name);

                        #[cfg(not(debug_assertions))]
                        Self::from_index(0)
                    }
                }

                fn default(block: &Block) -> Self {
                    debug_assert!(
                        Self::handles_block_id(block.id),
                        "{} is not a valid block for {}", block.name, #struct_name
                    );
                    Self::from_state_id(block.default_state.id)
                }

                fn to_props(&self) -> Vec<Property> {
                   vec![ #(#to_props_entries),* ]
                }

                #[allow(clippy::manual_range_patterns, clippy::single_match)]
                fn from_props(props: &[Property], block: &Block) -> Self {
                    #[cfg(debug_assertions)]
                    if !Self::handles_block_id(block.id) {
                        panic!("{} is not a valid block for {}", block.name, #struct_name);
                    }
                    let mut block_props = Self::default(block);
                    for prop in props {
                        match prop {
                            #(#from_props_arms)*
                            _ => {}
                        }
                    }
                    block_props
                }
            }
        });
    }
}

/// Deserialized flammability data for a block.
#[derive(Deserialize)]
pub struct FlammableStruct {
    /// Chance (0–300) that fire spreads to neighbouring blocks.
    pub spread_chance: u8,
    /// Chance (0–300) that the block itself burns away.
    pub burn_chance: u8,
}

impl ToTokens for FlammableStruct {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let spread_chance = &self.spread_chance;
        let burn_chance = &self.burn_chance;

        tokens.extend(quote! {
            Flammable {
                spread_chance: #spread_chance,
                burn_chance: #burn_chance,
            }
        });
    }
}

/// Axis-aligned bounding box used to describe block collision and outline shapes.
#[derive(Deserialize, Clone, Copy)]
pub struct BoundingBox {
    /// The minimum corner of the bounding box.
    pub min: Vector3<f64>,
    /// The maximum corner of the bounding box.
    pub max: Vector3<f64>,
}

impl ToTokens for BoundingBox {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let min_x = &self.min.x;
        let min_y = &self.min.y;
        let min_z = &self.min.z;

        let max_x = &self.max.x;
        let max_y = &self.max.y;
        let max_z = &self.max.z;

        tokens.extend(quote! {
            BoundingBox {
                min: Vector3::new(#min_x, #min_y, #min_z),
                max: Vector3::new(#max_x, #max_y, #max_z),
            }
        });
    }
}

#[derive(Deserialize, Copy, Clone, PartialEq, Eq)]
pub struct BlockStateId(pub u16);

impl ToTokens for BlockStateId {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let inner = self.0;
        tokens.extend(quote! { BlockStateId::new(#inner).unwrap() });
    }
}

/// Deserialized representation of a single block state as stored in `blocks.json`.
#[derive(Deserialize, Clone)]
pub struct BlockState {
    /// Globally unique numeric ID for this block state.
    pub id: BlockStateId,
    /// Bitfield encoding per-state boolean properties (random ticks, liquid, full cube, etc.).
    pub state_flags: u16,
    /// Bitfield encoding which sides of the block are solid.
    pub side_flags: u8,
    /// Light level emitted by this state (0–15).
    pub luminance: u8,
    /// Indices into the global shapes array for collision shape segments.
    pub collision_shapes: Vec<u16>,
    pub visual_shapes: Vec<u16>,
    /// Indices into the global shapes array for outline (selection) shape segments.
    pub outline_shapes: Vec<u16>,
    /// Opacity value for light propagation, if non-full.
    pub opacity: Option<u8>,
    /// Per-state override into the global sound type array; inherits `Block::sound_type` when absent.
    pub sound_type: Option<u8>,
}

/// Describes how a piston interacts with a block.
#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PistonBehavior {
    /// The block can be pushed and pulled normally.
    #[serde(alias = "PUSH_PULL")]
    Normal,
    /// The block is destroyed when pushed.
    #[serde(alias = "POPPED")]
    Destroy,
    /// The block prevents piston movement.
    Block,
    /// The piston ignores the block entirely.
    #[serde(alias = "IMMOVEABLE")]
    Ignore,
    /// The block can only be pushed, not pulled.
    #[serde(alias = "PUSH")]
    PushOnly,
}

impl PistonBehavior {
    fn to_tokens(&self) -> TokenStream {
        match self {
            Self::Normal => quote! { PistonBehavior::Normal },
            Self::Destroy => quote! { PistonBehavior::Destroy },
            Self::Block => quote! { PistonBehavior::Block },
            Self::Ignore => quote! { PistonBehavior::Ignore },
            Self::PushOnly => quote! { PistonBehavior::PushOnly },
        }
    }
}

#[derive(Deserialize, Copy, Clone)]
#[serde(rename_all = "snake_case")]
enum SpawnFloorPredicate {
    Never,
    Always,
    OcelotOrParrot,
    PolarBear,
    FireImmune,
}

impl ToTokens for SpawnFloorPredicate {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.extend(match self {
            Self::Never => quote! { SpawnFloorPredicate::Never },
            Self::Always => quote! { SpawnFloorPredicate::Always },
            Self::OcelotOrParrot => quote! { SpawnFloorPredicate::OcelotOrParrot },
            Self::PolarBear => quote! { SpawnFloorPredicate::PolarBear },
            Self::FireImmune => quote! { SpawnFloorPredicate::FireImmune },
        });
    }
}

#[derive(Deserialize, Copy, Clone)]
#[serde(rename_all = "snake_case")]
enum SuffocationPredicate {
    Never,
    Always,
}

impl ToTokens for SuffocationPredicate {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        tokens.extend(match self {
            Self::Never => quote! { SuffocationPredicate::Never },
            Self::Always => quote! { SuffocationPredicate::Always },
        });
    }
}

impl BlockState {
    /// Bit flag indicating this block is an air block (stored in `Block::block_flags`).
    const IS_AIR: u16 = 1 << 0;

    /// Bit flag indicating this state receives random tick events.
    const HAS_RANDOM_TICKS: u16 = 1 << 9;

    /// Set by codegen, not extractor.
    const IS_WATERLOGGED: u16 = 1 << 14;

    /// Returns `true` if this state receives random tick events.
    const fn has_random_ticks(&self) -> bool {
        self.state_flags & Self::HAS_RANDOM_TICKS != 0
    }

    /// The row of this state in the generated `BLOCK_STATES`.
    fn row(&self, block: &Block, state_flags: u16) -> String {
        format!(
            "StateRow({state_flags}, {}, {}, &{:?}, &{:?}, {}, {}),",
            self.side_flags,
            self.luminance,
            self.collision_shapes,
            self.outline_shapes,
            self.opacity.unwrap_or(0),
            self.sound_type.unwrap_or(block.sound_type),
        )
    }
}

fn state_id_pattern(ids: &[u16]) -> TokenStream {
    let mut ranges: Vec<(u16, u16)> = Vec::new();
    for &id in ids {
        match ranges.last_mut() {
            Some((_, end)) if *end + 1 == id => *end = id,
            _ => ranges.push((id, id)),
        }
    }
    let alternatives = ranges.iter().map(|&(start, end)| {
        let start = LitInt::new(&start.to_string(), Span::call_site());
        if start.base10_digits() == end.to_string() {
            quote! { #start }
        } else {
            let end = LitInt::new(&end.to_string(), Span::call_site());
            quote! { #start..=#end }
        }
    });
    quote! { #(#alternatives)|* }
}

const fn silent_sound_type() -> u8 {
    u8::MAX
}

/// Vanilla `BlockSoundSet` as stored in the `sound_types` table of `blocks.json`.
#[derive(Deserialize)]
pub struct SoundType {
    name: String,
    volume: f32,
    pitch: f32,
    break_sound: Option<String>,
    step_sound: Option<String>,
    place_sound: Option<String>,
    hit_sound: Option<String>,
    fall_sound: Option<String>,
}

impl ToTokens for SoundType {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let name = &self.name;
        let volume = self.volume;
        let pitch = self.pitch;
        let [break_sound, step_sound, place_sound, hit_sound, fall_sound] = [
            &self.break_sound,
            &self.step_sound,
            &self.place_sound,
            &self.hit_sound,
            &self.fall_sound,
        ]
        .map(|sound| match sound {
            Some(sound) => {
                let sound = names::pascal(&sound);
                quote! { Some(Sound::#sound) }
            }
            None => quote! { None },
        });
        tokens.extend(quote! {
            SoundType {
                name: #name,
                volume: #volume,
                pitch: #pitch,
                break_sound: #break_sound,
                step_sound: #step_sound,
                place_sound: #place_sound,
                hit_sound: #hit_sound,
                fall_sound: #fall_sound,
            }
        });
    }
}

#[derive(Deserialize, Copy, Clone)]
pub struct BlockId(pub u16);

impl ToTokens for BlockId {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let inner = self.0;
        tokens.extend(quote! { BlockId::new(#inner).unwrap() });
    }
}

/// Deserialized representation of a Minecraft block as stored in `blocks.json`.
#[derive(Deserialize)]
pub struct Block {
    /// Numeric block ID used in the protocol.
    pub id: BlockId,
    /// Registry name without the `minecraft:` namespace prefix.
    pub name: String,
    /// Translation key for the block's display name.
    // pub translation_key: String,
    /// Mining hardness; affects how long the block takes to break.
    pub hardness: f32,
    /// Blast resistance against explosions.
    pub blast_resistance: f32,
    pub map_color: u8,
    /// Numeric ID of the corresponding item, if any.
    pub item_id: u16,
    /// Flammability data, present only if the block can catch fire.
    pub flammable: Option<FlammableStruct>,
    /// Friction applied to entities walking on this block.
    pub slipperiness: f32,
    /// Horizontal velocity multiplier for entities inside this block.
    pub velocity_multiplier: f32,
    /// Jump velocity multiplier applied when jumping from this block.
    pub jump_velocity_multiplier: f32,
    /// Vertical bounce restitution (`Block.getBounceRestitution`).
    #[serde(default)]
    pub bounce_restitution: f32,
    /// Fraction of fall distance reduced on landing (`Block.getFallDistanceReduction`).
    #[serde(default)]
    pub fall_distance_reduction: f32,
    /// Hash keys referencing the properties defined for this block.
    pub properties: Vec<i32>,
    /// State ID of the default (canonical) block state.
    pub default_state_id: BlockStateId,
    /// Bitfield encoding block-constant boolean properties (air, burnable, tool required, etc.).
    pub block_flags: u16,
    /// Name of the note-block instrument for this block.
    pub instrument: String,
    /// How pistons interact with this block.
    pub piston_behavior: PistonBehavior,
    /// Index into the global sound type array. Missing for blocks without a sound set.
    #[serde(default = "silent_sound_type")]
    pub sound_type: u8,
    /// Associated block-entity type ID, if any.
    pub block_entity_type: Option<u16>,
    /// All possible states for this block in state-ID order.
    pub states: Vec<BlockState>,
    /// Experience points dropped when the block is mined, if any.
    pub experience: Option<Experience>,
    /// Loot table identifier
    pub loot_table: Option<String>,
    /// Position-derived shape offset applied by vanilla, if any.
    shape_offset: Option<BlockShapeOffset>,
    /// Spawn floor predicate for this block, if any.
    spawn_floor_predicate: Option<SpawnFloorPredicate>,
    /// Suffocation predicate for this block, if it differs from the default.
    suffocation_predicate: Option<SuffocationPredicate>,
    #[serde(skip)]
    property_slots: Vec<TokenStream>,
}

impl ToTokens for Block {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let id = self.id;
        let name = LitStr::new(&self.name, Span::call_site());
        //let translation_key = LitStr::new(&self.translation_key, Span::call_site());
        let hardness = &self.hardness;
        let blast_resistance = &self.blast_resistance;
        let map_color = &self.map_color;

        let item_id = LitInt::new(&self.item_id.to_string(), Span::call_site());
        let slipperiness = &self.slipperiness;
        let velocity_multiplier = &self.velocity_multiplier;
        let jump_velocity_multiplier = &self.jump_velocity_multiplier;
        let bounce_restitution = &self.bounce_restitution;
        let fall_distance_reduction = &self.fall_distance_reduction;
        let experience = if let Some(exp) = &self.experience {
            let exp_tokens = exp.to_token_stream();
            quote! { Some(#exp_tokens) }
        } else {
            quote! { None }
        };
        let loot_table = if let Some(loot) = &self.loot_table {
            let loot_lit = LitStr::new(loot, Span::call_site());
            quote! { Some(#loot_lit) }
        } else {
            quote! { None }
        };
        // flat states
        let first_state = Literal::usize_unsuffixed(self.states[0].id.0 as usize);
        let state_count = Literal::usize_unsuffixed(self.states.len());
        let default_state = Literal::usize_unsuffixed(self.default_state_id.0 as usize);
        let property_slots = &self.property_slots;
        let flammable = if let Some(flammable) = &self.flammable {
            let flammable_tokens = flammable.to_token_stream();
            quote! { Some(#flammable_tokens) }
        } else {
            quote! { None }
        };
        let instrument = format_ident!("{}", self.instrument.to_upper_camel_case());
        let piston_behavior = self.piston_behavior.to_tokens();
        let block_entity_type = if let Some(block_entity_type) = self.block_entity_type {
            let block_entity_type = LitInt::new(&block_entity_type.to_string(), Span::call_site());
            quote! { #block_entity_type }
        } else {
            quote! { u16::MAX }
        };
        tokens.extend(quote! {
            Block {
                id: #id,
                name: #name,
                hardness: #hardness,
                blast_resistance: #blast_resistance,
                map_color: #map_color,
                slipperiness: #slipperiness,
                velocity_multiplier: #velocity_multiplier,
                jump_velocity_multiplier: #jump_velocity_multiplier,
                bounce_restitution: #bounce_restitution,
                fall_distance_reduction: #fall_distance_reduction,
                item_id: #item_id,
                default_state: &mappings::BLOCK_STATES[#default_state],
                states: block_states(#first_state, #state_count),
                property_slots: &[#(#property_slots),*],
                flammable: #flammable,
                experience: #experience,
                loot_table: #loot_table,
                instrument: NoteblockInstrument::#instrument,
                piston_behavior: #piston_behavior,
                block_entity_type: #block_entity_type,
            }
        });
    }
}

/// The underlying data type of generated block property as classified in `properties.json`.
#[derive(Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "type")]
pub enum GeneratedPropertyType {
    /// A simple `true`/`false` boolean property.
    #[serde(rename = "boolean")]
    Boolean,
    /// An integer property with an inclusive range.
    #[serde(rename = "int")]
    Int {
        /// Minimum value (inclusive).
        min: u8,
        /// Maximum value (inclusive).
        max: u8,
    },
    /// A named-variant enum property.
    #[serde(rename = "enum")]
    Enum {
        /// The ordered list of variant strings.
        values: Vec<String>,
    },
}

/// A single block property entry as deserialized from `properties.json`.
#[derive(Deserialize, Clone)]
pub struct GeneratedProperty {
    /// A stable integer hash used to identify this property across blocks.
    hash_key: i32,
    /// The name used for the generated Rust enum type.
    enum_name: String,
    /// The property name as it appears in block state JSON.
    serialized_name: String,
    /// The kind and possible values of this property.
    #[serde(rename = "type")]
    #[serde(flatten)]
    property_type: GeneratedPropertyType,
}

impl GeneratedProperty {
    /// Converts this deserialized property into the intermediate `Property` used during code generation.
    fn to_property(&self) -> Property {
        let enum_name = match &self.property_type {
            GeneratedPropertyType::Boolean => "boolean".to_string(),
            GeneratedPropertyType::Int { min, max } => format!("integer_{min}_to_{max}"),
            GeneratedPropertyType::Enum { .. } => self.enum_name.clone(),
        };

        let values = match &self.property_type {
            GeneratedPropertyType::Boolean => {
                vec!["true".to_string(), "false".to_string()]
            }
            GeneratedPropertyType::Int { min, max } => {
                let mut values = Vec::new();
                for i in *min..=*max {
                    values.push(format!("L{i}"));
                }
                values
            }
            GeneratedPropertyType::Enum { values } => values.clone(),
        };

        Property {
            enum_name,
            serialized_name: self.serialized_name.clone(),
            values,
        }
    }
}

/// Intermediate representation of a block property used while building the property group map.
#[derive(Clone)]
struct Property {
    /// The Rust enum type name for this property.
    enum_name: String,
    /// The JSON key name for this property.
    serialized_name: String,
    /// All possible string values this property can take.
    values: Vec<String>,
}

/// Top-level container for all block assets loaded from `blocks.json`.
#[derive(Deserialize)]
pub struct BlockAssets {
    /// All blocks with their states and properties.
    pub blocks: Vec<Block>,
    /// All unique bounding boxes referenced by block states.
    pub shapes: Vec<BoundingBox>,
    /// All unique sound types referenced by block states.
    pub sound_types: Vec<SoundType>,
    /// Registry names of all block entity types.
    pub block_entity_types: Vec<String>,
}

#[derive(Deserialize)]
struct BlockShapeOffset {
    #[serde(rename = "type")]
    offset_type: BlockShapeOffsetType,
    max_horizontal: f32,
    max_vertical: f32,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum BlockShapeOffsetType {
    Xz,
    Xyz,
}

/// The numeric id of every block, for tables that cannot use `BlockId`.
pub fn build_ids() -> TokenStream {
    let blocks: BlockAssets = read_json("blocks.json");
    let ids = blocks.blocks.iter().map(|block| {
        let name = format_ident!("{}", const_block_name_from_block_name(&block.name));
        let id = Literal::u16_unsuffixed(block.id.0);
        quote! { pub const #name: u16 = #id; }
    });
    quote! { #(#ids)* }
}

/// The block data that has no logic. [`build`] turns it into the types of `pumpkin-data`.
pub fn build_tables() -> TokenStream {
    generate().1
}

/// Reads all block assets and generates the complete block registry `TokenStream`.
pub fn build() -> TokenStream {
    generate().0
}

fn generate() -> (TokenStream, TokenStream) {
    let be_blocks_data = read_bytes("bedrock/block_states.nbt");
    let mut be_blocks_cursor = Cursor::new(be_blocks_data);
    let be_blocks = get_be_data_from_nbt(&mut be_blocks_cursor);

    let geyser_blocks_data = read_bytes("bedrock/blocks.nbt");
    let geyser_nbt_compound =
        pumpkin_nbt::nbt_compress::read_gzip_compound_tag(Cursor::new(geyser_blocks_data)).unwrap();
    let bedrock_mappings_list = geyser_nbt_compound
        .get_list("bedrock_mappings")
        .expect("Missing bedrock_mappings list in Geyser blocks.nbt");

    let blocks_assets: BlockAssets = read_json("blocks.json");

    let shape_offset_arms = blocks_assets
        .blocks
        .iter()
        .filter_map(|block| {
            let offset = block.shape_offset.as_ref()?;
            let block = format_ident!("{}", const_block_name_from_block_name(&block.name));
            let offset_type = match offset.offset_type {
                BlockShapeOffsetType::Xz => quote! { ShapeOffsetType::Xz },
                BlockShapeOffsetType::Xyz => quote! { ShapeOffsetType::Xyz },
            };
            let max_horizontal = offset.max_horizontal;
            let max_vertical = offset.max_vertical;

            Some(quote! {
                BlockId::#block => Some(ShapeOffset {
                    offset_type: #offset_type,
                    max_horizontal: #max_horizontal,
                    max_vertical: #max_vertical,
                }),
            })
        })
        .collect::<Vec<_>>();

    let generated_properties: Vec<GeneratedProperty> = read_json("properties.json");

    let generated_prop_map: BTreeMap<i32, &GeneratedProperty> = generated_properties
        .iter()
        .map(|p| (p.hash_key, p))
        .collect();

    let property_key_names: std::collections::BTreeSet<String> = generated_properties
        .iter()
        .map(|p| p.serialized_name.clone())
        .collect();
    let property_key_variants: Vec<Ident> = property_key_names
        .iter()
        .map(|name| Ident::new(&name.to_upper_camel_case(), Span::call_site()))
        .collect();
    let property_key_literals: Vec<&str> = property_key_names.iter().map(String::as_str).collect();

    struct EnumPropMeta {
        prop_variant_name: String,
        canonical_enum_name: String,
        shared_none_variants: Vec<(String, String)>,
    }

    let mut props_by_key: BTreeMap<String, Vec<&GeneratedProperty>> = BTreeMap::new();
    for prop in &generated_properties {
        props_by_key
            .entry(prop.serialized_name.clone())
            .or_default()
            .push(prop);
    }

    let mut enum_prop_meta: BTreeMap<i32, EnumPropMeta> = BTreeMap::new();
    let mut property_enum_variants = Vec::new();
    let mut property_key_arms = Vec::new();
    let mut property_value_str_arms = Vec::new();
    let mut property_from_key_and_int_arms = Vec::new();
    let mut property_from_key_value_str_arms = Vec::new();
    let mut property_matches_shared_none_arms = Vec::new();

    for (key_name, group) in &props_by_key {
        let key_ident = Ident::new(&key_name.to_upper_camel_case(), Span::call_site());
        let has_bool = group
            .iter()
            .any(|p| matches!(p.property_type, GeneratedPropertyType::Boolean));
        let has_int = group
            .iter()
            .any(|p| matches!(p.property_type, GeneratedPropertyType::Int { .. }));

        let enum_entries: Vec<(&GeneratedProperty, String, &[String])> = group
            .iter()
            .filter_map(|p| match &p.property_type {
                GeneratedPropertyType::Enum { values } => {
                    Some((*p, p.enum_name.to_upper_camel_case(), values.as_slice()))
                }
                _ => None,
            })
            .collect();

        let mut canonical_for_entry: Vec<(String, &[String])> =
            Vec::with_capacity(enum_entries.len());
        let mut unique_canonical_enums: BTreeMap<String, &[String]> = BTreeMap::new();
        for (_, enum_camel, values) in &enum_entries {
            let canon_name = enum_entries
                .iter()
                .find(|(_, _, other_vals)| {
                    other_vals.len() > values.len() && values.iter().all(|v| other_vals.contains(v))
                })
                .map_or_else(
                    || enum_camel.clone(),
                    |(_, other_camel, _)| other_camel.clone(),
                );
            let canon_vals_slice = enum_entries
                .iter()
                .find(|(_, c, _)| *c == canon_name)
                .map(|(_, _, v)| *v)
                .unwrap();
            unique_canonical_enums.insert(canon_name.clone(), canon_vals_slice);
            canonical_for_entry.push((canon_name, canon_vals_slice));
        }

        let total_distinct_types =
            usize::from(has_bool) + usize::from(has_int) + unique_canonical_enums.len();

        let mut canon_with_none: Vec<(String, String)> = Vec::new();
        for (canon_name, canon_vals) in &unique_canonical_enums {
            let prop_var = if total_distinct_types == 1 {
                key_name.to_upper_camel_case()
            } else {
                canon_name.clone()
            };
            if canon_vals.iter().any(|v| v == "none") {
                canon_with_none.push((prop_var, canon_name.clone()));
            }
        }

        for ((p, _, _), (canon_name, _)) in enum_entries.iter().zip(canonical_for_entry.iter()) {
            let prop_variant_name = if total_distinct_types == 1 {
                key_name.to_upper_camel_case()
            } else {
                canon_name.clone()
            };
            let shared_none_variants: Vec<(String, String)> = canon_with_none
                .iter()
                .filter(|(_, other_canon)| other_canon != canon_name)
                .cloned()
                .collect();
            enum_prop_meta.insert(
                p.hash_key,
                EnumPropMeta {
                    prop_variant_name,
                    canonical_enum_name: canon_name.clone(),
                    shared_none_variants,
                },
            );
        }

        if canon_with_none.len() > 1 {
            for i in 0..canon_with_none.len() {
                for j in 0..canon_with_none.len() {
                    if i != j {
                        let (pv_a, ce_a) = &canon_with_none[i];
                        let (pv_b, ce_b) = &canon_with_none[j];
                        let pv_a_ident = Ident::new(pv_a, Span::call_site());
                        let ce_a_ident = Ident::new(ce_a, Span::call_site());
                        let pv_b_ident = Ident::new(pv_b, Span::call_site());
                        let ce_b_ident = Ident::new(ce_b, Span::call_site());
                        property_matches_shared_none_arms.push(quote! {
                            (Self::#pv_a_ident(#ce_a_ident::None), Self::#pv_b_ident(#ce_b_ident::None)) => true,
                        });
                    }
                }
            }
        }

        if has_bool {
            property_enum_variants.push(quote! { #key_ident(bool) });
            property_key_arms.push(quote! { Self::#key_ident(_) => PropertyKey::#key_ident, });
            property_value_str_arms.push(quote! {
                Self::#key_ident(v) => if v { "true" } else { "false" },
            });
        }
        if has_int {
            property_enum_variants.push(quote! { #key_ident(u8) });
            property_key_arms.push(quote! { Self::#key_ident(_) => PropertyKey::#key_ident, });
            property_value_str_arms.push(quote! {
                Self::#key_ident(v) => if (v as usize) < INT_STRS.len() { INT_STRS[v as usize] } else { "0" },
            });
            property_from_key_and_int_arms.push(quote! {
                PropertyKey::#key_ident => Some(Self::#key_ident(value)),
            });
        }
        for (canon_name, _) in &unique_canonical_enums {
            let prop_var = if total_distinct_types == 1 {
                key_name.to_upper_camel_case()
            } else {
                canon_name.clone()
            };
            let var_ident = Ident::new(&prop_var, Span::call_site());
            let canon_ident = Ident::new(canon_name, Span::call_site());
            property_enum_variants.push(quote! { #var_ident(#canon_ident) });
            property_key_arms.push(quote! { Self::#var_ident(_) => PropertyKey::#key_ident, });
            property_value_str_arms.push(quote! { Self::#var_ident(v) => v.to_value(), });
        }

        if has_int {
            property_from_key_value_str_arms.push(quote! {
                PropertyKey::#key_ident => value.parse::<u8>().ok().map(Self::#key_ident),
            });
        } else {
            let mut val_arms = Vec::new();
            let mut seen_vals = HashSet::new();
            if has_bool {
                seen_vals.insert("true");
                seen_vals.insert("false");
                val_arms.push(quote! { "true" => Some(Self::#key_ident(true)), });
                val_arms.push(quote! { "false" => Some(Self::#key_ident(false)), });
            }
            for (canon_name, canon_vals) in &unique_canonical_enums {
                let prop_var = if total_distinct_types == 1 {
                    key_name.to_upper_camel_case()
                } else {
                    canon_name.clone()
                };
                let var_ident = Ident::new(&prop_var, Span::call_site());
                let canon_ident = Ident::new(canon_name, Span::call_site());
                for val_str in *canon_vals {
                    if seen_vals.insert(val_str.as_str()) {
                        let val_ident =
                            Ident::new(&val_str.to_upper_camel_case(), Span::call_site());
                        val_arms.push(quote! {
                            #val_str => Some(Self::#var_ident(#canon_ident::#val_ident)),
                        });
                    }
                }
            }
            property_from_key_value_str_arms.push(quote! {
                PropertyKey::#key_ident => match value {
                    #(#val_arms)*
                    _ => None,
                },
            });
        }
    }

    let mut random_tick_states = Vec::new();
    let mut air_states = Vec::new();

    let mut constants_list = Vec::new();
    let mut block_id_constants = Vec::new();
    let mut block_from_name_entries = Vec::new();
    let mut block_from_item_id_arms = Vec::new();
    let mut block_state_to_bedrock = Vec::new();
    // Unmapped Java states fall back to Bedrock air.
    let air_be_network_id = *be_blocks
        .get("air")
        .and_then(|variants| variants.first())
        .map(|(id, _)| id)
        .expect("block_states.nbt is missing minecraft:air");
    let mut spawn_floor_predicate_arms = Vec::new();
    let mut suffocation_predicate_arms = Vec::new();

    let mut visual_overrides = BTreeMap::<Vec<u16>, Vec<u16>>::new();
    let mut type_from_raw_id_array = Vec::new();
    let mut state_rows = Vec::new();
    let mut state_count = 0usize;

    let mut property_enums: BTreeMap<String, PropertyStruct> = BTreeMap::new();
    for generated_property in &generated_properties {
        if matches!(
            generated_property.property_type,
            GeneratedPropertyType::Enum { .. }
        ) {
            let property = generated_property.to_property();
            let renamed_property = property.enum_name.to_upper_camel_case();
            property_enums
                .entry(renamed_property.clone())
                .or_insert_with(|| PropertyStruct {
                    name: renamed_property,
                    values: property.values,
                });
        }
    }
    let mut block_properties: Vec<BlockPropertyStruct> = Vec::new();
    let mut property_collection_map: BTreeMap<Vec<i32>, PropertyCollectionData> = BTreeMap::new();
    let mut existing_item_ids: HashSet<u16> = HashSet::new();

    let mut max_block_properties = 0usize;
    let mut property_value_consts: BTreeMap<String, Vec<TokenStream>> = BTreeMap::new();
    for mut block in blocks_assets.blocks {
        let mut property_collection = HashSet::new();
        let mut property_mapping = Vec::new();

        for property_hash in &block.properties {
            let generated_property = generated_prop_map
                .get(property_hash)
                .expect("Property hash not found in generated_properties");

            property_collection.insert(generated_property.hash_key);

            let property = generated_property.to_property();
            let renamed_property = property.enum_name.to_upper_camel_case();

            let property_type = match &generated_property.property_type {
                GeneratedPropertyType::Boolean => PropertyType::Bool,
                GeneratedPropertyType::Int { min, max } => PropertyType::Int {
                    min: *min,
                    max: *max,
                },
                GeneratedPropertyType::Enum { values } => {
                    let meta = enum_prop_meta
                        .get(&generated_property.hash_key)
                        .expect("Enum metadata missing");
                    PropertyType::Enum {
                        name: renamed_property.clone(),
                        values: values.clone(),
                        prop_variant_name: meta.prop_variant_name.clone(),
                        canonical_enum_name: meta.canonical_enum_name.clone(),
                        shared_none_variants: meta.shared_none_variants.clone(),
                    }
                }
            };

            if let PropertyType::Enum { name, .. } = &property_type {
                property_enums
                    .entry(name.clone())
                    .or_insert_with(|| PropertyStruct {
                        name: name.clone(),
                        values: property.values.clone(),
                    });
            }

            property_mapping.push(PropertyVariantMapping {
                original_name: property.serialized_name,
                property_type,
            });
        }

        // property slots
        let mut strides = vec![0u16; property_mapping.len()];
        let mut multiplier = 1u16;
        let mut waterlogged_multiplier = None;
        for (slot, mapping) in property_mapping.iter().enumerate().rev() {
            strides[slot] = multiplier;
            if mapping.original_name == "waterlogged" {
                // waterlogged bool: index 0 = true
                assert!(
                    matches!(mapping.property_type, PropertyType::Bool),
                    "{}: waterlogged is not a boolean",
                    block.name
                );
                waterlogged_multiplier = Some(multiplier);
            }
            multiplier *= mapping.property_type.variant_count();
        }
        assert_eq!(multiplier as usize, block.states.len(), "{}", block.name);
        max_block_properties = max_block_properties.max(property_mapping.len());
        block.property_slots = property_mapping
            .iter()
            .zip(&strides)
            .zip(&block.properties)
            .map(|((mapping, stride), hash)| {
                let key = Ident::new(
                    &mapping.original_name.to_upper_camel_case(),
                    Span::call_site(),
                );
                let values_name = format!(
                    "{}_VALUES",
                    generated_prop_map[hash].enum_name.to_shouty_snake_case()
                );
                let values = format_ident!("{}", values_name);
                property_value_consts
                    .entry(values_name)
                    .or_insert_with(|| mapping.property_type.value_tokens(&key));
                quote! {
                    PropertySlot { key: PropertyKey::#key, stride: #stride, values: #values }
                }
            })
            .collect();

        let const_ident = format_ident!("{}", const_block_name_from_block_name(&block.name));
        let name_str = &block.name;
        let item_id = block.item_id;
        let block_id = block.id;

        if let Some(predicate) = block.spawn_floor_predicate {
            spawn_floor_predicate_arms.push(quote! {
                BlockId::#const_ident => #predicate,
            });
        }

        if let Some(predicate) = block.suffocation_predicate {
            suffocation_predicate_arms.push(quote! {
                BlockId::#const_ident => #predicate,
            });
        }

        constants_list.push(quote! {
            pub const #const_ident: Self = #block;
        });

        block_id_constants.push(quote! {
            pub const #const_ident: Self = #block_id;
        });

        type_from_raw_id_array.push((block.id.0, quote! { Block::#const_ident }));

        block_from_name_entries.push(quote! {
            #name_str => BlockId::#const_ident,
        });

        // Names the block in the table and in the diffs of the table.
        state_rows.push(format!("// {}", block.name));
        for (i, state) in block.states.iter().enumerate() {
            if state.visual_shapes != state.collision_shapes {
                visual_overrides
                    .entry(state.visual_shapes.clone())
                    .or_default()
                    .push(state.id.0);
            }
            if state.has_random_ticks() {
                let state_id = LitInt::new(&state.id.0.to_string(), Span::call_site());
                random_tick_states.push(state_id);
            }
            let mut state_flags = block.block_flags | state.state_flags;
            if state_flags & BlockState::IS_AIR != 0 {
                air_states.push(state.id.0);
            }
            if waterlogged_multiplier.is_some_and(|m| (i as u16 / m) % 2 == 0) {
                state_flags |= BlockState::IS_WATERLOGGED;
            }
            assert_eq!(state.id.0 as usize, state_count, "states are not in order");
            state_count += 1;
            state_rows.push(state.row(&block, state_flags));

            let mut matched_be_id = air_be_network_id;

            if let Some(geyser_entry) = bedrock_mappings_list.get(state.id.0 as usize) {
                let (bedrock_name, bedrock_props) = parse_geyser_entry(geyser_entry, &block.name);

                if let Some(be_variants) = be_blocks.get(&bedrock_name) {
                    matched_be_id = be_variants
                        .iter()
                        .find(|(_, be_props)| {
                            bedrock_props
                                .iter()
                                .all(|(k, v)| be_props.get(k).is_some_and(|be_v| be_v == v))
                        })
                        .map_or_else(
                            || be_variants.first().map_or(air_be_network_id, |(id, _)| *id),
                            |(id, _)| *id,
                        );
                } else if let Some(be_variants) = be_blocks.get(&block.name) {
                    matched_be_id = be_variants.first().map_or(air_be_network_id, |(id, _)| *id);
                }
            } else if let Some(be_variants) = be_blocks.get(&block.name) {
                matched_be_id = be_variants.first().map_or(air_be_network_id, |(id, _)| *id);
            }

            block_state_to_bedrock.push((state.id.0, matched_be_id));
        }

        if !property_collection.is_empty() {
            let mut property_collection_vec: Vec<i32> = property_collection.into_iter().collect();
            property_collection_vec.sort_unstable();

            property_collection_map
                .entry(property_collection_vec)
                .or_insert_with(|| PropertyCollectionData::from_mappings(property_mapping))
                .add_block(block.name.clone(), block.id.0);
        }

        if existing_item_ids.insert(item_id) {
            block_from_item_id_arms.push(quote! {
                #item_id => Some(Self::from_id(BlockId::#const_ident)),
            });
        }
    }

    let mut block_properties_from_state_and_block_id_arms = Vec::new();
    let mut block_properties_from_props_and_name_arms = Vec::new();

    let mut emitted_aliases = HashSet::new();
    for property_group in property_collection_map.values() {
        emitted_aliases.insert(property_group_name_from_derived_name(
            &property_group.derive_name(),
        ));
    }

    for property_group in property_collection_map.into_values() {
        let struct_name = property_group_name_from_derived_name(&property_group.derive_name());
        let property_name = Ident::new(&struct_name, Span::call_site());

        let mut group_aliases = Vec::new();

        if let Some(canonical) = common_suffix_group_alias(&property_group.blocks) {
            if emitted_aliases.insert(canonical.clone()) {
                group_aliases.push(Ident::new(&canonical, Span::call_site()));
            }
        }

        for (b_name, _) in &property_group.blocks {
            let alias_name = format!("{}_properties", b_name).to_upper_camel_case();
            if emitted_aliases.insert(alias_name.clone()) {
                group_aliases.push(Ident::new(&alias_name, Span::call_site()));
            }
        }

        let idents: Box<_> = property_group
            .blocks
            .iter()
            .map(|(name, _)| Ident::new(&const_block_name_from_block_name(name), Span::call_site()))
            .collect();

        block_properties_from_state_and_block_id_arms.push(quote! {
            #(BlockId::#idents)|* => Box::new(#property_name::from_state_id(state_id)),
        });
        block_properties_from_props_and_name_arms.push(quote! {
            #(BlockId::#idents)|* => Box::new(#property_name::from_props(props, self)),
        });

        block_properties.push(BlockPropertyStruct {
            data: property_group,
            aliases: group_aliases,
        });
    }

    let shapes = blocks_assets.shapes.iter().map(ToTokens::to_token_stream);
    let sound_types = blocks_assets
        .sound_types
        .iter()
        .map(ToTokens::to_token_stream);

    let air_state_ids = state_id_pattern(&air_states);
    let property_value_names = property_value_consts
        .keys()
        .map(|name| format_ident!("{}", name));
    let property_value_lists = property_value_consts.values();

    let block_props = block_properties.iter().map(ToTokens::to_token_stream);
    let properties = property_enums.values().map(ToTokens::to_token_stream);

    let block_entity_types = blocks_assets
        .block_entity_types
        .iter()
        .map(|entity_type| LitStr::new(entity_type, Span::call_site()));

    let visual_arms = visual_overrides.iter().map(|(shapes, states)| {
        quote! { #(#states)|* => &[#(#shapes),*], }
    });
    let state_rows = crate::layout::rows(state_rows);

    let max_index = block_state_to_bedrock
        .iter()
        .map(|(idx, _)| *idx)
        .max()
        .unwrap_or(0);
    let mut state_to_bedrock_tokens =
        vec![proc_macro2::Literal::u32_unsuffixed(air_be_network_id); (max_index + 1) as usize];
    for (state_id, id_lit) in block_state_to_bedrock {
        state_to_bedrock_tokens[state_id as usize] = proc_macro2::Literal::u32_unsuffixed(id_lit);
    }
    let block_state_to_bedrock_t = quote! { #(#state_to_bedrock_tokens),* };

    let type_from_raw_id_vec = fill_array(type_from_raw_id_array);
    let max_type_id = type_from_raw_id_vec.len();
    let type_from_raw_id_items = quote! { #(#type_from_raw_id_vec),* };

    let Bitset {
        items,
        mod_ident,
        contains_ident,
    } = &gen_u16_bitset(
        "RANDOM_TICKS",
        &random_tick_states
            .iter()
            .map(|it| it.base10_parse().unwrap())
            .collect::<Vec<u16>>(),
    );

    let main = quote! {
        #[allow(clippy::wildcard_imports, clippy::enum_glob_use, clippy::too_many_lines, clippy::match_same_arms)]
        use pumpkin_util::math::boundingbox::BoundingBox;

        use crate::{
            BlockState, BlockStateId, Block, BlockId,
            blocks::{Flammable, PropertySlot, ShapeOffset, ShapeOffsetType, SpawnFloorPredicate, SuffocationPredicate},
        };
        use crate::block_state::{PistonBehavior, SoundType};
        use crate::sound::Sound;
        use pumpkin_util::math::int_provider::{UniformIntProvider, IntProvider, NormalIntProvider};
        use pumpkin_util::math::experience::Experience;
        use pumpkin_util::math::vector3::Vector3;
        use std::collections::BTreeMap;

        #items

        pub const MAX_BLOCK_PROPERTIES: usize = #max_block_properties;

        #(pub const #property_value_names: &[Property] = &[#(#property_value_lists),*];)*

        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
        pub enum PropertyKey {
            #(#property_key_variants),*
        }

        impl PropertyKey {
            #[must_use]
            pub const fn to_str(self) -> &'static str {
                match self {
                    #(Self::#property_key_variants => #property_key_literals),*
                }
            }

            #[must_use]
            #[allow(clippy::should_implement_trait)]
            pub fn from_str(name: &str) -> Option<Self> {
                match name {
                    #(#property_key_literals => Some(Self::#property_key_variants),)*
                    _ => None,
                }
            }
        }

        impl AsRef<str> for PropertyKey {
            fn as_ref(&self) -> &str {
                self.to_str()
            }
        }

        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum Property {
            #(#property_enum_variants),*
        }

        impl Property {
            #[must_use]
            pub const fn key(self) -> PropertyKey {
                match self {
                    #(#property_key_arms)*
                }
            }

            #[must_use]
            pub const fn key_str(self) -> &'static str {
                self.key().to_str()
            }

            #[must_use]
            pub const fn value_str(self) -> &'static str {
                const INT_STRS: [&str; 26] = [
                    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9",
                    "10", "11", "12", "13", "14", "15", "16", "17", "18", "19",
                    "20", "21", "22", "23", "24", "25",
                ];
                match self {
                    #(#property_value_str_arms)*
                }
            }

            #[must_use]
            pub const fn from_key_and_int(key: PropertyKey, value: u8) -> Option<Self> {
                match key {
                    #(#property_from_key_and_int_arms)*
                    _ => None,
                }
            }

            #[must_use]
            pub fn from_key_value_str(key: PropertyKey, value: &str) -> Option<Self> {
                match key {
                    #(#property_from_key_value_str_arms)*
                }
            }

            #[must_use]
            pub fn from_str_pair(key: &str, value: &str) -> Option<Self> {
                PropertyKey::from_str(key).and_then(|k| Self::from_key_value_str(k, value))
            }

            #[must_use]
            pub fn matches_property(self, other: Self) -> bool {
                self == other || match (self, other) { #(#property_matches_shared_none_arms)* _ => false }
            }
        }

        #[derive(Clone, Copy, Debug)]
        pub struct BlockProperty {
            pub name: &'static str,
            pub values: &'static [&'static str],
        }

        pub trait BlockProperties where Self: 'static {
            fn to_index(&self) -> u16;
            fn from_index(index: u16) -> Self where Self: Sized;
            fn handles_block_id(id: BlockId) -> bool where Self: Sized;
            fn to_state_id(&self, block: &Block) -> BlockStateId;
            fn from_state_id(id: BlockStateId, block: &Block) -> Self where Self: Sized;
            fn default(block: &Block) -> Self where Self: Sized;
            fn to_props(&self) -> Vec<Property>;
            fn from_props(props: &[Property], block: &Block) -> Self where Self: Sized;
        }

        pub trait EnumVariants {
            fn variant_count() -> u16;
            fn to_index(&self) -> u16;
            fn from_index(index: u16) -> Self;
            fn to_value(&self) -> &'static str;
            fn from_value(value: &str) -> Self;
        }

        pub use pumpkin_data_tables::block_tables::COLLISION_SHAPES;

        pub const SOUND_TYPES: &[SoundType] = &[
            #(#sound_types),*
        ];

        pub const BLOCK_ENTITY_TYPES: &[&str] = &[
            #(#block_entity_types),*
        ];

        #[inline(always)]
        #[must_use]
        pub const fn is_air(id: BlockStateId) -> bool {
            matches!(id.as_u16(), #air_state_ids)
        }

        #[inline(always)]
        #[must_use]
        pub const fn is_liquid(id: BlockStateId) -> bool {
            BlockState::from_id(id).is_liquid()
        }

        #[inline(always)]
        #[must_use]
        pub fn has_random_ticks(id: BlockStateId) -> bool {
            #mod_ident::#contains_ident(id.as_u16())
        }

        #[must_use]
        pub const fn blocks_movement(block_state: &BlockState, id: BlockId) -> bool {
            block_state.is_solid() && !matches!(id, BlockId::COBWEB | BlockId::BAMBOO_SAPLING)
        }

        impl BlockState {
            pub(crate) fn visual_shapes(&self) -> &'static [u16] {
                match self.id.as_u16() {
                    #(#visual_arms)*
                    _ => self.collision_shapes,
                }
            }

            /// Get a [`BlockState`] from a [`BlockStateId`].
            /// If you need access to the block use `BlockState::from_id_with_block` instead.
            #[inline]
            #[must_use]
            pub const fn from_id(id: BlockStateId) -> &'static Self {
                // SAFETY: BlockStateId < STATE_COUNT, see layout asserts.
                unsafe { lookup(&mappings::BLOCK_STATES, id.as_u16()) }
            }

            #[doc = r" Get a block state from a state id and the corresponding block."]
            #[inline]
            #[must_use]
            pub const fn from_id_with_block(id: BlockStateId) -> (&'static Block, &'static Self) {
                let block = Block::from_state_id(id);
                let state = Self::from_id(id);
                (block, state)
            }

            #[must_use]
            pub const fn to_be_network_id(id: BlockStateId) -> u32 {
                // SAFETY: BlockStateId < STATE_COUNT, see layout asserts.
                unsafe { *lookup(&pumpkin_data_tables::block_tables::STATE_ID_TO_BEDROCK, id.as_u16()) }
            }
        }

        impl BlockStateId {
            pub const AIR: Self = Block::AIR.default_state.id;

            pub(crate) const STATE_COUNT: u16 = mappings::BLOCK_STATES.len() as u16;
        }

        // unchecked lookup
        #[inline(always)]
        const unsafe fn lookup<T>(table: &'static [T], index: u16) -> &'static T {
            unsafe { &*table.as_ptr().add(index as usize) }
        }

        // block states
        const fn block_states(first: usize, len: usize) -> &'static [BlockState] {
            mappings::BLOCK_STATES.split_at(first).1.split_at(len).0
        }

        mod mappings {
            use super::NoteblockInstrument;
            use crate::block_state::PistonBehavior;
            use pumpkin_data_tables::block_tables::STATE_ROWS;
            use crate::{Block, BlockId, BlockState, BlockStateId};
            use phf;

            const STATE_COUNT: usize = STATE_ROWS.len();

            pub(super) static BLOCK_FROM_NAME_MAP: phf::Map<&'static str, BlockId> = phf::phf_map!{
                #(#block_from_name_entries)*
            };

            pub(super) static BLOCK_ID_FROM_STATE_ID: [BlockId; STATE_COUNT] = {
                let mut ids = [BlockId::AIR; STATE_COUNT];
                let mut index = 0;
                while index < BLOCKS.len() {
                    let states = BLOCKS[index].states;
                    let first = states[0].id.as_u16() as usize;
                    let mut offset = 0;
                    while offset < states.len() {
                        ids[first + offset] = BLOCKS[index].id;
                        offset += 1;
                    }
                    index += 1;
                }
                ids
            };

            // flat blocks
            pub(super) static BLOCKS: [Block; #max_type_id] = [
                #type_from_raw_id_items
            ];

            // flat states
            pub(super) static BLOCK_STATES: [BlockState; STATE_COUNT] = {
                let mut states = [const {
                    BlockState {
                        id: BlockStateId::new(0).unwrap(),
                        state_flags: 0,
                        side_flags: 0,
                        luminance: 0,
                        collision_shapes: &[],
                        outline_shapes: &[],
                        opacity: 0,
                        sound_type: 0,
                    }
                }; STATE_COUNT];
                let mut index = 0;
                while index < STATE_COUNT {
                    let state = &mut states[index];
                    let row = &STATE_ROWS[index];
                    state.id = BlockStateId::new(index as u16).unwrap();
                    state.state_flags = row.0;
                    state.side_flags = row.1;
                    state.luminance = row.2;
                    state.collision_shapes = row.3;
                    state.outline_shapes = row.4;
                    state.opacity = row.5;
                    state.sound_type = row.6;
                    index += 1;
                }
                states
            };

            // layout asserts
            const _: () = {
                let mut state = 0;
                while state < BLOCK_STATES.len() {
                    assert!(BLOCK_STATES[state].id.as_u16() as usize == state);
                    state += 1;
                }
                let mut index = 0;
                while index < BLOCKS.len() {
                    let block = &BLOCKS[index];
                    assert!(block.id.as_u16() as usize == index);
                    let first = block.states[0].id.as_u16() as usize;
                    let default = block.default_state.id.as_u16() as usize;
                    assert!(default >= first && default < first + block.states.len());
                    let mut offset = 0;
                    while offset < block.states.len() {
                        assert!(BLOCK_ID_FROM_STATE_ID[first + offset].as_u16() == block.id.as_u16());
                        offset += 1;
                    }
                    index += 1;
                }
            };
        }


        impl Block {
            #(#constants_list)*

            #[must_use]
            pub const fn spawn_floor_predicate(&self) -> SpawnFloorPredicate {
                match self.id {
                    #(#spawn_floor_predicate_arms)*
                    _ => SpawnFloorPredicate::Default,
                }
            }

            #[must_use]
            pub const fn suffocation_predicate(&self) -> SuffocationPredicate {
                match self.id {
                    #(#suffocation_predicate_arms)*
                    _ => SuffocationPredicate::Default,
                }
            }

            pub(crate) const fn shape_offset(&self) -> Option<ShapeOffset> {
                match self.id {
                    #(#shape_offset_arms)*
                    _ => None,
                }
            }

            #[doc = r" Try to parse a block from a resource location string."]
            #[inline]
            #[must_use]
            pub fn from_registry_key(name: &str) -> Option<&'static Self> {
                mappings::BLOCK_FROM_NAME_MAP.get(name).map(|id| Self::from_id(*id))
            }

            #[doc = r" Try to get a block from a namespace prefixed name."]
            #[must_use]
            pub fn from_name(name: &str) -> Option<&'static Self> {
                let key = name.strip_prefix("minecraft:").unwrap_or(name);
                mappings::BLOCK_FROM_NAME_MAP.get(key).map(|id| Self::from_id(*id))
            }

            /// Get a [`Block`] from a [`BlockId`]
            #[inline]
            #[must_use]
            pub const fn from_id(id: BlockId) -> &'static Self {
                // SAFETY: BlockId < BLOCK_COUNT, see layout asserts.
                unsafe { lookup(&mappings::BLOCKS, id.as_u16()) }
            }

            /// Get a [`Block`] from a state id
            #[inline]
            #[must_use]
            pub const fn from_state_id(id: BlockStateId) -> &'static Self {
                Self::from_id(BlockId::from_state_id(id))
            }

            #[doc = r" Try to parse a block from an item id."]
            #[must_use]
            pub const fn from_item_id(id: u16) -> Option<&'static Self> {
                #[allow(unreachable_patterns)]
                match id {
                    #(#block_from_item_id_arms)*
                    _ => None
                }
            }

            #[track_caller]
            #[doc = r" Get the properties of the block."]
            pub fn properties(&self, state_id: BlockStateId) -> Option<Box<dyn BlockProperties>> {
                Some(match self.id {
                    #(#block_properties_from_state_and_block_id_arms)*
                    _ => return None,
                })
            }

            #[track_caller]
            #[doc = r" Get the properties of the block."]
            pub fn from_properties(&self, props: &[Property]) -> Box<dyn BlockProperties> {
                match self.id {
                    #(#block_properties_from_props_and_name_arms)*
                    _ => panic!("Invalid props")
                }
            }
        }

        impl BlockId {
            #(#block_id_constants)*

            pub(crate) const BLOCK_COUNT: u16 = mappings::BLOCKS.len() as u16;

            /// Get a [`BlockId`] from a [`BlockStateId`]
            #[inline]
            #[must_use]
            pub const fn from_state_id(id: BlockStateId) -> BlockId {
                // SAFETY: BlockStateId < STATE_COUNT, see layout asserts.
                unsafe { *lookup(&mappings::BLOCK_ID_FROM_STATE_ID, id.as_u16()) }
            }
        }

        #(#properties)*

        #(#block_props)*

        impl Facing {
            #[must_use]
            pub const fn opposite(&self) -> Self {
                match self {
                    Self::North => Self::South,
                    Self::South => Self::North,
                    Self::East => Self::West,
                    Self::West => Self::East,
                    Self::Up => Self::Down,
                    Self::Down => Self::Up,
                }
            }
        }

        impl HorizontalFacing {
            #[must_use]
            pub fn all() -> [Self; 4] {
                [
                    Self::North,
                    Self::South,
                    Self::West,
                    Self::East,
                ]
            }

            #[must_use]
            pub fn to_offset(&self) -> Vector3<i32> {
                match self {
                    Self::North => (0, 0, -1),
                    Self::South => (0, 0, 1),
                    Self::West => (-1, 0, 0),
                    Self::East => (1, 0, 0),
                }
                .into()
            }
            #[must_use]
            pub const fn to_axis(&self) -> HorizontalAxis {
                match self {
                    Self::North | Self::South => HorizontalAxis::Z,
                    Self::West | Self::East => HorizontalAxis::X,
                }
            }
             #[must_use]
            pub const fn to_facing(&self) -> HorizontalFacing {
                match self {
                    Self::North => HorizontalFacing::North,
                    Self::South => HorizontalFacing::South,
                    Self::West => HorizontalFacing::West,
                    Self::East => HorizontalFacing::East,
                }
            }
            #[must_use]
            pub const fn opposite(&self) -> Self {
                match self {
                    Self::North => Self::South,
                    Self::South => Self::North,
                    Self::West => Self::East,
                    Self::East => Self::West,
                }
            }

            #[must_use]
            pub const fn rotate_clockwise(&self) -> Self {
                match self {
                    Self::North => Self::East,
                    Self::South => Self::West,
                    Self::West => Self::North,
                    Self::East => Self::South,
                }
            }

            #[must_use]
            pub const fn rotate_counter_clockwise(&self) -> Self {
                match self {
                    Self::North => Self::West,
                    Self::South => Self::East,
                    Self::West => Self::South,
                    Self::East => Self::North,
                }
            }
        }

        impl RailShape {
            #[must_use]
            pub const fn is_ascending(&self) -> bool {
                matches!(self, Self::AscendingEast | Self::AscendingWest | Self::AscendingNorth | Self::AscendingSouth)
            }
        }

        impl RailShapeStraight {
            #[must_use]
            pub const fn is_ascending(&self) -> bool {
                matches!(self, Self::AscendingEast | Self::AscendingWest | Self::AscendingNorth | Self::AscendingSouth)
            }
        }
    };
    let tables = quote! {
        use pumpkin_util::math::{boundingbox::BoundingBox, vector3::Vector3};

        pub const COLLISION_SHAPES: &[BoundingBox] = &[
            #(#shapes),*
        ];

        /// The fields of a `BlockState` in order, without its id. The id is the position of the row.
        pub struct StateRow(
            pub u16,
            pub u8,
            pub u8,
            pub &'static [u16],
            pub &'static [u16],
            pub u8,
            pub u8,
        );

        pub const STATE_ROWS: &[StateRow; #state_count] = &[#state_rows];

        /// The network id of every state on Bedrock.
        pub static STATE_ID_TO_BEDROCK: [u32; #state_count] = [#block_state_to_bedrock_t];
    };
    (main, tables)
}

/// Parses the Bedrock Edition block palette NBT file into a map of block names to their state variants.
///
/// Bedrock network IDs are hashes of the block state, so they are taken verbatim from the dump
/// instead of being derived from the palette order.
///
/// # Arguments
/// – `reader` – a readable byte source positioned at the start of the NBT data.
#[expect(clippy::type_complexity)]
fn get_be_data_from_nbt<R: Read + Seek>(
    reader: &mut R,
) -> BTreeMap<String, Vec<(u32, BTreeMap<String, String>)>> {
    let mut block_data: BTreeMap<String, Vec<(u32, BTreeMap<String, String>)>> = BTreeMap::new();

    let data_start = reader.stream_position().unwrap();
    let data_end = reader.seek(SeekFrom::End(0)).unwrap();
    let _ = reader.seek(SeekFrom::Start(data_start));

    let nbt_reader =
        &mut NbtReadHelperBedrock::new(pumpkin_nbt::deserializer::NbtStreamReader(&mut *reader));

    loop {
        if nbt_reader.reader().0.stream_position().unwrap() >= data_end {
            break;
        }

        let nbt = pumpkin_nbt::Nbt::read(nbt_reader).unwrap();

        let block_name = {
            let raw_name = nbt.get_string("name").unwrap();
            names::bare(raw_name).to_string()
        };

        let properties = nbt
            .get_compound("states")
            .unwrap()
            .clone()
            .into_iter()
            .map(|(key, val)| {
                let unpacked = match val {
                    pumpkin_nbt::tag::NbtTag::Byte(v) => {
                        if v == 1 {
                            "true".into()
                        } else {
                            "false".into()
                        }
                    }
                    pumpkin_nbt::tag::NbtTag::Int(v) => v.to_string(),
                    pumpkin_nbt::tag::NbtTag::String(v) => v.into(),
                    _ => {
                        panic!("Unexpected type for {}. Value: {val:?}", key);
                    }
                };

                (key.into(), unpacked)
            })
            .collect::<BTreeMap<_, _>>();

        let network_id = nbt
            .get_int("network_id")
            .expect("Missing network_id in block_states.nbt entry") as u32;

        if !block_name.is_empty() {
            block_data
                .entry(block_name)
                .or_default()
                .push((network_id, properties));
        }
    }

    block_data
}

fn parse_geyser_entry(
    entry: &pumpkin_nbt::tag::NbtTag,
    java_block_name: &str,
) -> (String, BTreeMap<String, String>) {
    let compound = match entry {
        pumpkin_nbt::tag::NbtTag::Compound(c) => c,
        _ => panic!("Expected NbtCompound in Geyser bedrock_mappings list"),
    };

    let raw_identifier = compound
        .get_string("bedrock_identifier")
        .filter(|s| !s.is_empty())
        .unwrap_or(java_block_name);

    let bedrock_identifier = names::bare(raw_identifier).to_string();

    let mut properties = BTreeMap::new();
    if let Some(state_comp) = compound.get_compound("state") {
        for (key, val) in state_comp.clone() {
            let unpacked = match val {
                pumpkin_nbt::tag::NbtTag::Byte(v) => {
                    if v == 1 {
                        "true".to_string()
                    } else {
                        "false".to_string()
                    }
                }
                pumpkin_nbt::tag::NbtTag::Int(v) => v.to_string(),
                pumpkin_nbt::tag::NbtTag::String(v) => v.to_string(),
                _ => {
                    panic!(
                        "Unexpected NBT type in Geyser state tag for {}. Value: {:?}",
                        key, val
                    );
                }
            };
            properties.insert(key.to_string(), unpacked);
        }
    }

    (bedrock_identifier, properties)
}
