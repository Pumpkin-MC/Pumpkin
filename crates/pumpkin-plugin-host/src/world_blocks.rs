use crate::common::Position;
use pumpkin_data::{
    Block as InternalBlock, BlockDirection as InternalBlockDirection, BlockId,
    BlockState as InternalBlockState, BlockStateId as InternalBlockStateId,
    block_properties::NoteblockInstrument as InternalNoteblockInstrument,
    block_state::PistonBehavior as InternalPistonBehavior,
    entity::{EntityType, MobCategory as InternalMobCategory},
    tag::Taggable,
};
use pumpkin_macros::api;
use pumpkin_util::math::{
    boundingbox::BoundingBox as InternalBoundingBox, position::BlockPos as InternalBlockPos,
};
use pumpkin_world::world::BlockFlags as InternalBlockFlags;

pub const API_INTERFACE: &str = "world";

/// Defines how a block reacts when pushed by a piston.
#[api(mirror = InternalPistonBehavior)]
#[derive(Clone, Copy)]
pub enum PistonBehavior {
    /// Normal behavior; the block can be pushed and pulled.
    Normal,
    /// The block is destroyed when pushed.
    Destroy,
    /// The block cannot be pushed or pulled.
    Block,
    /// The block is ignored by pistons.
    Ignore,
    /// The block can only be pushed, not pulled.
    PushOnly,
}

/// Flags used to control block updates and notifications.
#[api(flags)]
#[derive(Clone, Copy)]
pub struct BlockFlags {
    /// Notifies neighbor blocks of the change.
    pub notify_neighbors: bool,
    /// Notifies client listeners of the change.
    pub notify_listeners: bool,
    /// Forces the block state even if it's the same.
    pub force_state: bool,
    /// Skips dropping items when the block is removed.
    pub skip_drops: bool,
    /// Indicates the block was moved (e.g., by a piston).
    pub moved: bool,
    /// Skips state replacement for redstone wires.
    pub skip_redstone_wire_state_replacement: bool,
    /// Skips the callback when a block entity is replaced.
    pub skip_block_entity_replaced_callback: bool,
    /// Skips the callback when a block is added.
    pub skip_block_added_callback: bool,
}

impl From<BlockFlags> for InternalBlockFlags {
    fn from(flags: BlockFlags) -> Self {
        let mut internal = Self::empty();
        if flags.notify_neighbors {
            internal |= Self::NOTIFY_NEIGHBORS;
        }
        if flags.notify_listeners {
            internal |= Self::NOTIFY_LISTENERS;
        }
        if flags.force_state {
            internal |= Self::FORCE_STATE;
        }
        if flags.skip_drops {
            internal |= Self::SKIP_DROPS;
        }
        if flags.moved {
            internal |= Self::MOVED;
        }
        if flags.skip_redstone_wire_state_replacement {
            internal |= Self::SKIP_REDSTONE_WIRE_STATE_REPLACEMENT;
        }
        if flags.skip_block_entity_replaced_callback {
            internal |= Self::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
        }
        if flags.skip_block_added_callback {
            internal |= Self::SKIP_BLOCK_ADDED_CALLBACK;
        }
        internal
    }
}

/// Flammability properties of a block.
#[api]
#[derive(Clone, Copy)]
pub struct Flammable {
    pub spread_chance: u8,
    pub burn_chance: u8,
}

/// Represents an axis-aligned bounding box.
#[api]
#[derive(Clone, Copy)]
pub struct BoundingBox {
    pub min: Position,
    pub max: Position,
}

/// Musical instruments used by note blocks.
#[api(mirror = InternalNoteblockInstrument)]
#[derive(Clone, Copy)]
pub enum NoteblockInstrument {
    Harp,
    Basedrum,
    Snare,
    Hat,
    Bass,
    Flute,
    Bell,
    Guitar,
    Chime,
    Xylophone,
    IronXylophone,
    CowBell,
    Didgeridoo,
    Bit,
    Banjo,
    Pling,
    Trumpet,
    TrumpetExposed,
    TrumpetOxidized,
    TrumpetWeathered,
    Zombie,
    Skeleton,
    Creeper,
    Dragon,
    WitherSkeleton,
    Piglin,
    CustomHead,
}

/// Detailed information about a block's state.
#[api]
#[derive(Clone)]
pub struct BlockState {
    /// The internal numerical ID of the block state.
    pub id: u16,
    /// The numerical ID of the parent block type.
    pub block_id: u16,
    /// The namespaced identifier of the parent block type.
    pub block_name: String,
    /// The light level emitted by this block (0-15).
    pub luminance: u8,
    /// How much light this block blocks.
    pub opacity: u8,
    /// The hardness of the block, determining mining speed.
    pub hardness: f32,
    /// Whether this block is considered air.
    pub is_air: bool,
    /// Whether this block is a liquid.
    pub is_liquid: bool,
    /// Whether this block is a solid.
    pub is_solid: bool,
    /// Whether this block occupies a full cube.
    pub is_full_cube: bool,
    /// How this block behaves when pushed by a piston.
    pub piston_behavior: PistonBehavior,
    /// Whether this block receives random ticks.
    pub has_random_ticks: bool,
    /// Whether this block can catch fire.
    pub burnable: bool,
    /// Whether a specific tool is required to mine this block and get drops.
    pub tool_required: bool,
    /// Whether this block has transparency on its sides.
    pub sided_transparency: bool,
    /// Whether this block can be replaced by another block (e.g., grass).
    pub replaceable: bool,
    /// Whether this block is considered a solid block for redstone purposes.
    pub is_solid_block: bool,
    /// The numerical ID of the block entity type, if any.
    pub block_entity_type: u16,
    /// The instrument used for note blocks when placed on top of this block.
    pub instrument: NoteblockInstrument,
    /// The collision shapes of this block.
    pub collision_shapes: Vec<BoundingBox>,
    /// The outline shapes of this block.
    pub outline_shapes: Vec<BoundingBox>,
    /// Whether the bottom side of the block is solid.
    pub down_side_solid: bool,
    /// Whether the top side of the block is solid.
    pub up_side_solid: bool,
    /// Whether the north side of the block is solid.
    pub north_side_solid: bool,
    /// Whether the south side of the block is solid.
    pub south_side_solid: bool,
    /// Whether the west side of the block is solid.
    pub west_side_solid: bool,
    /// Whether the east side of the block is solid.
    pub east_side_solid: bool,
    /// Whether the center of the bottom side is solid.
    pub down_center_solid: bool,
    /// Whether the center of the top side is solid.
    pub up_center_solid: bool,
    /// The color of this block when displayed on a map.
    pub map_color: u8,
    /// The block state's property key-value pairs (e.g. facing=north).
    pub properties: Vec<(String, String)>,
}

/// Static definition of a Minecraft block type.
#[api]
#[derive(Clone)]
pub struct Block {
    /// The internal numerical ID of the block type.
    pub id: u16,
    /// The unique namespaced ID (e.g., "minecraft:stone").
    pub name: String,
    /// How hard the block is to break (-1.0 for unbreakable blocks).
    pub hardness: f32,
    /// Resistance to explosions.
    pub blast_resistance: f32,
    /// The color of this block when displayed on a map.
    pub map_color: u8,
    /// The friction coefficient (0.6 default, 0.98 for ice).
    pub slipperiness: f32,
    /// How much this block affects entity walk speed.
    pub velocity_multiplier: f32,
    /// How much this block affects entity jump height.
    pub jump_velocity_multiplier: f32,
    /// The item ID associated with this block in inventory/drops.
    pub item_id: u16,
    /// The default block state ID when placed without extra properties.
    pub default_state_id: u16,
    /// All valid state IDs belonging to this block type.
    pub state_ids: Vec<u16>,
    /// Whether this block is solid by default.
    pub is_solid: bool,
    /// Whether this block is considered air.
    pub is_air: bool,
    /// Whether this block is flammable.
    pub is_flammable: bool,
    /// Flammability details if flammable.
    pub flammable: Option<Flammable>,
}

/// A simple wrapper for a block state ID.
#[api]
#[derive(Clone, Copy)]
pub struct BlockStateId {
    pub id: u16,
}

/// A block's registry name and its property key-value pairs for a state ID.
#[api]
#[derive(Clone)]
pub struct BlockStateInfo {
    pub name: String,
    pub properties: Vec<(String, String)>,
}

impl From<InternalBoundingBox> for BoundingBox {
    fn from(bb: InternalBoundingBox) -> Self {
        Self {
            min: bb.min.into(),
            max: bb.max.into(),
        }
    }
}

impl From<&InternalBlock> for Block {
    fn from(block: &InternalBlock) -> Self {
        Self {
            id: block.id.as_u16(),
            name: block.name.to_string(),
            hardness: block.hardness,
            blast_resistance: block.blast_resistance,
            map_color: block.map_color,
            slipperiness: block.slipperiness,
            velocity_multiplier: block.velocity_multiplier,
            jump_velocity_multiplier: block.jump_velocity_multiplier,
            item_id: block.item_id,
            default_state_id: block.default_state.id.as_u16(),
            state_ids: block.states.iter().map(|s| s.id.as_u16()).collect(),
            is_solid: block.is_solid(),
            is_air: block.is_air(),
            is_flammable: block.flammable.is_some(),
            flammable: block.flammable.as_ref().map(|f| Flammable {
                spread_chance: f.spread_chance,
                burn_chance: f.burn_chance,
            }),
        }
    }
}

#[must_use]
pub fn to_block_state(state: &InternalBlockState, pos: Option<&InternalBlockPos>) -> BlockState {
    let dummy_pos = InternalBlockPos::new(0, 0, 0);
    let internal_pos = pos.unwrap_or(&dummy_pos);
    let block = InternalBlock::from_state_id(state.id);
    let properties = block
        .properties(state.id)
        .map(|p| {
            p.to_props()
                .into_iter()
                .map(|prop| (prop.key_str().to_string(), prop.value_str().to_string()))
                .collect()
        })
        .unwrap_or_default();

    BlockState {
        id: state.id.as_u16(),
        block_id: block.id.as_u16(),
        block_name: block.name.to_string(),
        luminance: state.luminance,
        opacity: state.opacity,
        hardness: block.hardness,
        is_air: state.is_air(),
        is_liquid: state.is_liquid(),
        is_solid: state.is_solid(),
        is_full_cube: state.is_full_cube(),
        piston_behavior: block.piston_behavior.into(),
        has_random_ticks: state.has_random_ticks(),
        burnable: state.burnable(),
        tool_required: state.tool_required(),
        sided_transparency: state.sided_transparency(),
        replaceable: state.replaceable(),
        is_solid_block: state.is_solid_block(),
        block_entity_type: block.block_entity_type,
        instrument: block.instrument.into(),
        collision_shapes: state
            .get_block_collision_shapes_at(internal_pos)
            .map(BoundingBox::from)
            .collect(),
        outline_shapes: state
            .get_block_outline_shapes_at(internal_pos)
            .map(BoundingBox::from)
            .collect(),
        down_side_solid: state.is_side_solid(InternalBlockDirection::Down),
        up_side_solid: state.is_side_solid(InternalBlockDirection::Up),
        north_side_solid: state.is_side_solid(InternalBlockDirection::North),
        south_side_solid: state.is_side_solid(InternalBlockDirection::South),
        west_side_solid: state.is_side_solid(InternalBlockDirection::West),
        east_side_solid: state.is_side_solid(InternalBlockDirection::East),
        down_center_solid: state.is_center_solid(InternalBlockDirection::Down),
        up_center_solid: state.is_center_solid(InternalBlockDirection::Up),
        map_color: block.map_color,
        properties,
    }
}

/// Resolves a block name and optional properties to a block state ID.
/// Returns none if the block name is unknown.
#[api]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "the WIT signature takes ownership"
)]
pub fn resolve_block_state(name: &str, properties: Vec<(String, String)>) -> Option<u16> {
    let block = InternalBlock::from_name(name)?;

    if properties.is_empty() {
        return Some(block.default_state.id.as_u16());
    }

    let props: Vec<pumpkin_data::Property> = properties
        .iter()
        .filter_map(|(k, v)| pumpkin_data::Property::from_str_pair(k, v))
        .collect();
    // from_properties/from_value panics on unknown property values,
    // so catch panics to avoid crashing on schematics from other MC versions.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let block_props = block.from_properties(&props);
        block_props.to_state_id(block).as_u16()
    }));
    result.ok()
}

/// Resolves a block state ID back to its block name and properties.
/// Returns none if the state ID is unknown.
#[api]
#[must_use]
pub fn block_state_to_info(state_id: u16) -> Option<BlockStateInfo> {
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let bsid = InternalBlockStateId::new_or_air(state_id);
        let block = InternalBlock::from_state_id(bsid);
        let name = format!("minecraft:{}", block.name);
        let properties = block
            .properties(bsid)
            .map(|p| {
                p.to_props()
                    .into_iter()
                    .map(|prop| (prop.key_str().to_string(), prop.value_str().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        BlockStateInfo { name, properties }
    }));
    result.ok()
}

/// Gets a block type by its numerical block ID.
#[api]
#[must_use]
pub fn get_block_by_id(id: u16) -> Option<Block> {
    BlockId::new(id).map(|id| Block::from(InternalBlock::from_id(id)))
}

/// Gets a block type by its namespaced name (e.g., "minecraft:stone" or "stone").
#[api]
#[must_use]
pub fn get_block_by_name(name: &str) -> Option<Block> {
    InternalBlock::from_name(name).map(Block::from)
}

/// Gets all registered blocks.
#[api]
#[must_use]
pub fn get_all_blocks() -> Vec<Block> {
    let mut blocks = Vec::with_capacity(BlockId::COUNT as usize);
    for raw_id in 0..BlockId::COUNT {
        if let Some(id) = BlockId::new(raw_id) {
            blocks.push(Block::from(InternalBlock::from_id(id)));
        }
    }
    blocks
}

/// Gets the names of all registered blocks.
#[api]
#[must_use]
pub fn get_all_block_names() -> Vec<String> {
    let mut names = Vec::with_capacity(BlockId::COUNT as usize);
    for raw_id in 0..BlockId::COUNT {
        if let Some(id) = BlockId::new(raw_id) {
            names.push(InternalBlock::from_id(id).name.to_string());
        }
    }
    names
}

/// Gets the total number of registered block types.
#[api]
#[must_use]
pub const fn get_block_count() -> u32 {
    BlockId::COUNT as u32
}

/// Gets the total number of registered block states.
#[api]
#[must_use]
pub const fn get_block_state_count() -> u32 {
    InternalBlockStateId::COUNT as u32
}

/// Gets all valid block states for a block type.
#[api]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "the WIT signature takes ownership"
)]
pub fn get_states_for_block(block: Block) -> Vec<BlockState> {
    let block_id = BlockId::new_or_air(block.id);
    let block_ref = InternalBlock::from_id(block_id);
    block_ref
        .states
        .iter()
        .map(|s| to_block_state(s, None))
        .collect()
}

/// Gets all valid block states for a numerical block ID.
#[api]
#[must_use]
pub fn get_states_for_block_id(block_id: u16) -> Vec<BlockState> {
    let Some(id) = BlockId::new(block_id) else {
        return Vec::new();
    };
    let block_ref = InternalBlock::from_id(id);
    block_ref
        .states
        .iter()
        .map(|s| to_block_state(s, None))
        .collect()
}

/// Gets all valid state IDs for a numerical block ID.
#[api]
#[must_use]
pub fn get_state_ids_for_block_id(block_id: u16) -> Vec<u16> {
    let Some(id) = BlockId::new(block_id) else {
        return Vec::new();
    };
    let block_ref = InternalBlock::from_id(id);
    block_ref.states.iter().map(|s| s.id.as_u16()).collect()
}

/// Gets property key-value pairs for a numerical block state ID.
#[api]
#[must_use]
pub fn get_block_properties(state_id: u16) -> Vec<(String, String)> {
    let bsid = InternalBlockStateId::new_or_air(state_id);
    let block = InternalBlock::from_state_id(bsid);
    block
        .properties(bsid)
        .map(|p| {
            p.to_props()
                .into_iter()
                .map(|prop| (prop.key_str().to_string(), prop.value_str().to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// Gets the block type associated with a block state ID.
#[api]
#[must_use]
pub fn get_block_from_state_id(state_id: u16) -> Option<Block> {
    InternalBlockStateId::new(state_id).map(|id| Block::from(InternalBlock::from_state_id(id)))
}

/// Gets the block type associated with a block state.
#[api]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "the WIT signature takes ownership"
)]
pub fn get_block_from_state(state: BlockState) -> Block {
    let bsid = InternalBlockStateId::new_or_air(state.id);
    Block::from(InternalBlock::from_state_id(bsid))
}

/// Gets the default block state for a block type.
#[api]
#[must_use]
#[expect(
    clippy::needless_pass_by_value,
    reason = "the WIT signature takes ownership"
)]
pub fn get_default_state_from_block(block: Block) -> BlockState {
    let block_id = BlockId::new_or_air(block.id);
    let block_ref = InternalBlock::from_id(block_id);
    to_block_state(block_ref.default_state, None)
}

/// Gets the default block state for a numerical block ID.
#[api]
#[must_use]
pub fn get_default_state_from_block_id(block_id: u16) -> Option<BlockState> {
    BlockId::new(block_id).map(|id| {
        let block = InternalBlock::from_id(id);
        to_block_state(block.default_state, None)
    })
}

/// Gets the detailed block state for a numerical block state ID.
#[api]
#[must_use]
pub fn get_block_state_by_id(state_id: u16) -> Option<BlockState> {
    InternalBlockStateId::new(state_id).map(|id| {
        let state = InternalBlockState::from_id(id);
        to_block_state(state, None)
    })
}

/// Returns whether the block with `block-name` (e.g. `"minecraft:diamond_ore"` or `"diamond_ore"`) belongs to `tag` (e.g. `"#c:ores"`, `"c:ores"`, or `"minecraft:mineable/pickaxe"`).
#[api]
#[must_use]
pub fn is_block_in_tag(block_name: &str, tag: &str) -> bool {
    let Some(block) = InternalBlock::from_name(block_name) else {
        return false;
    };
    block.is_tagged_with(tag).unwrap_or(false)
}

/// Returns whether the block with numerical `block-id` belongs to `tag`.
#[api]
#[must_use]
pub fn is_block_id_in_tag(block_id: u16, tag: &str) -> bool {
    let Some(id) = BlockId::new(block_id) else {
        return false;
    };
    InternalBlock::from_id(id)
        .is_tagged_with(tag)
        .unwrap_or(false)
}

/// Returns the registry keys of all blocks in `tag` (e.g. `"c:ores"` or `"minecraft:mineable/pickaxe"`).
#[api]
#[must_use]
pub fn get_blocks_in_tag(tag: &str) -> Vec<String> {
    InternalBlock::get_tag_values(tag)
        .map(|vals| vals.iter().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Returns the numerical block IDs of all blocks in `tag`.
#[api]
#[must_use]
pub fn get_block_ids_in_tag(tag: &str) -> Vec<u16> {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    let ids =
        pumpkin_data::tag::get_tag_ids(pumpkin_data::tag::RegistryKey::Block, tag).or_else(|| {
            if !tag.contains(':') {
                let full = format!("minecraft:{tag}");
                pumpkin_data::tag::get_tag_ids(pumpkin_data::tag::RegistryKey::Block, &full)
            } else if let Some(stripped) = tag.strip_prefix("minecraft:") {
                pumpkin_data::tag::get_tag_ids(pumpkin_data::tag::RegistryKey::Block, stripped)
            } else {
                None
            }
        });
    ids.map(|ids| ids.to_vec()).unwrap_or_default()
}

/// Returns all block tags that the block with `block-name` belongs to.
#[api]
#[must_use]
pub fn get_block_tags(block_name: &str) -> Vec<String> {
    let Some(block) = InternalBlock::from_name(block_name) else {
        return Vec::new();
    };
    let block_id = block.id.as_u16();
    pumpkin_data::loaded_tags::snapshot()
        .all(pumpkin_data::tag::RegistryKey::Block)
        .into_iter()
        .filter(|(_, ids)| ids.contains(&block_id))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// The vanilla spawning category of an entity type.
#[api(since = "0.3.0")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MobCategory {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
    Misc,
}

/// Returns the vanilla mob category for a registry name such as `"minecraft:zombie"`, or `none` for an unknown type.
#[api(since = "0.3.0")]
#[must_use]
pub fn get_entity_type_category(entity_type_name: &str) -> Option<MobCategory> {
    let category = EntityType::from_name(entity_type_name)?.category;
    match category {
        c if *c == InternalMobCategory::MONSTER => Some(MobCategory::Monster),
        c if *c == InternalMobCategory::CREATURE => Some(MobCategory::Creature),
        c if *c == InternalMobCategory::AMBIENT => Some(MobCategory::Ambient),
        c if *c == InternalMobCategory::AXOLOTLS => Some(MobCategory::Axolotls),
        c if *c == InternalMobCategory::UNDERGROUND_WATER_CREATURE => {
            Some(MobCategory::UndergroundWaterCreature)
        }
        c if *c == InternalMobCategory::WATER_CREATURE => Some(MobCategory::WaterCreature),
        c if *c == InternalMobCategory::WATER_AMBIENT => Some(MobCategory::WaterAmbient),
        c if *c == InternalMobCategory::MISC => Some(MobCategory::Misc),
        _ => None,
    }
}

/// Returns whether the entity type with `entity-type-name` (e.g. `"minecraft:skeleton"` or `"skeleton"`) belongs to `tag` (e.g. `"#minecraft:undead"` or `"minecraft:skeletons"`).
#[api]
#[must_use]
pub fn is_entity_type_in_tag(entity_type_name: &str, tag: &str) -> bool {
    let name = entity_type_name
        .strip_prefix("minecraft:")
        .unwrap_or(entity_type_name);
    let Some(entity_type) = pumpkin_data::entity::EntityType::from_name(name) else {
        return false;
    };
    entity_type.is_tagged_with(tag).unwrap_or(false)
}

/// Returns the registry keys of all entity types in `tag`.
#[api]
#[must_use]
pub fn get_entity_types_in_tag(tag: &str) -> Vec<String> {
    pumpkin_data::entity::EntityType::get_tag_values(tag)
        .map(|vals| vals.iter().map(str::to_string).collect())
        .unwrap_or_default()
}

/// Returns all entity type tags that `entity-type-name` belongs to.
#[api]
#[must_use]
pub fn get_entity_type_tags(entity_type_name: &str) -> Vec<String> {
    let name = entity_type_name
        .strip_prefix("minecraft:")
        .unwrap_or(entity_type_name);
    let Some(entity_type) = pumpkin_data::entity::EntityType::from_name(name) else {
        return Vec::new();
    };
    let entity_id = entity_type.id;
    pumpkin_data::loaded_tags::snapshot()
        .all(pumpkin_data::tag::RegistryKey::EntityType)
        .into_iter()
        .filter(|(_, ids)| ids.contains(&entity_id))
        .map(|(tag_name, _)| tag_name.to_string())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{MobCategory, get_entity_type_category};

    #[test]
    fn entity_type_categories_match_vanilla() {
        for (name, expected) in [
            ("minecraft:zombie", Some(MobCategory::Monster)),
            ("cow", Some(MobCategory::Creature)),
            ("bat", Some(MobCategory::Ambient)),
            ("axolotl", Some(MobCategory::Axolotls)),
            ("glow_squid", Some(MobCategory::UndergroundWaterCreature)),
            ("squid", Some(MobCategory::WaterCreature)),
            ("cod", Some(MobCategory::WaterAmbient)),
            ("arrow", Some(MobCategory::Misc)),
            ("not_an_entity", None),
            ("custom:zombie", None),
        ] {
            assert_eq!(get_entity_type_category(name), expected, "{name}");
        }
    }
}
