//! Registers Filament blocks and the vanilla states Polymer shows clients in their place.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use pumpkin_core::block::entities::DynamicBlockEntityRegistration;
use pumpkin_data::block_registry::{
    BlockDrops, BlockRegistration, PlacementRule, PlacementSource, PropertyDefinition,
    PropertyKind, ShapeDefinition,
};
use pumpkin_data::client_items::ClientItem;
use pumpkin_data::item::Item;
use pumpkin_data::item_registry::ItemRegistration;
use pumpkin_data::{Block, BlockId, BlockStateId};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::filament::{AreaExecute, BlockModel, Decoration, FilamentBlock},
};

/// `HORIZONTAL_FACING` values in vanilla order.
const FACINGS: [&str; 4] = ["north", "south", "west", "east"];

// The four connection bits in Polymer's BARS_* enum order.
const BAR_CONNECTIONS: [&str; 16] = [
    "center",
    "north",
    "south",
    "north_south",
    "west",
    "north_west",
    "south_west",
    "north_south_west",
    "east",
    "north_east",
    "east_south",
    "north_east_south",
    "east_west",
    "north_east_west",
    "east_south_west",
    "north_east_south_west",
];

/// The generated states Polymer hands out for a model type, in Polymer's order.
fn usable_states(model_type: &str) -> Result<Vec<u16>> {
    if let Some(bars) = model_type.strip_prefix("bars_") {
        return bar_states(bars);
    }
    // `DefaultModelData`: every note block and target state except the default ones. The
    // remaining sources of full blocks are only needed beyond these 1364 states.
    match model_type {
        "full_block" => Ok([&Block::NOTE_BLOCK, &Block::TARGET]
            .into_iter()
            .flat_map(|block| {
                let default = block.default_state.id;
                block
                    .states
                    .iter()
                    .map(|s| s.id)
                    .filter(move |&id| id != default)
            })
            .map(|id| id.as_u16())
            .collect()),
        "vines" => vine_states(),
        "leaves" | "leaves_waterlogged" => leaf_states(
            &[
                &Block::AZALEA_LEAVES,
                &Block::FLOWERING_AZALEA_LEAVES,
                &Block::BIRCH_LEAVES,
                &Block::SPRUCE_LEAVES,
                &Block::PALE_OAK_LEAVES,
                &Block::YELLOW_POPLAR_LEAVES,
                &Block::ORANGE_POPLAR_LEAVES,
                &Block::RED_POPLAR_LEAVES,
            ],
            model_type.ends_with("_waterlogged"),
        ),
        "biome_colored_leaves" | "biome_colored_leaves_waterlogged" => leaf_states(
            &[
                &Block::OAK_LEAVES,
                &Block::JUNGLE_LEAVES,
                &Block::ACACIA_LEAVES,
                &Block::DARK_OAK_LEAVES,
                &Block::MANGROVE_LEAVES,
            ],
            model_type.ends_with("_waterlogged"),
        ),
        "chain_x"
        | "chain_y"
        | "chain_z"
        | "chain_x_waterlogged"
        | "chain_y_waterlogged"
        | "chain_z_waterlogged" => copper_states(
            [
                &Block::COPPER_CHAIN,
                &Block::EXPOSED_COPPER_CHAIN,
                &Block::WEATHERED_COPPER_CHAIN,
                &Block::OXIDIZED_COPPER_CHAIN,
            ],
            &[
                ("axis", &model_type["chain_".len()..="chain_".len()]),
                ("waterlogged", boolean(model_type.ends_with("_waterlogged"))),
            ],
        ),
        "lantern" | "lantern_hanging" | "lantern_waterlogged" | "lantern_hanging_waterlogged" => {
            copper_states(
                [
                    &Block::WAXED_COPPER_LANTERN,
                    &Block::WAXED_EXPOSED_COPPER_LANTERN,
                    &Block::WAXED_WEATHERED_COPPER_LANTERN,
                    &Block::WAXED_OXIDIZED_COPPER_LANTERN,
                ],
                &[
                    ("hanging", boolean(model_type.contains("_hanging"))),
                    ("waterlogged", boolean(model_type.ends_with("_waterlogged"))),
                ],
            )
        }
        "sculk_sensor"
        | "sculk_sensor_waterlogged"
        | "sculk_sensor_active"
        | "sculk_sensor_active_waterlogged" => sculk_states(
            model_type.contains("_active"),
            model_type.ends_with("_waterlogged"),
        ),
        "trapdoor_top"
        | "trapdoor_top_waterlogged"
        | "trapdoor_bottom"
        | "trapdoor_bottom_waterlogged" => trapdoor_states(
            if model_type.contains("_top") {
                "top"
            } else {
                "bottom"
            },
            model_type.ends_with("_waterlogged"),
        ),
        other => Err(format!("tipo de modelo de Filament {other} fuera del contrato").into()),
    }
}

fn boolean(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn state_with(block: &Block, values: &[(&str, &str)]) -> Result<BlockStateId> {
    let properties = values
        .iter()
        .map(|(key, value)| {
            block
                .parse_property(key, value)
                .map_err(|error| format!("{}: {key}: {error:?}", block.name))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(block.apply_properties(block.default_state.id, &properties))
}

fn vine_states() -> Result<Vec<u16>> {
    let berries = state_with(&Block::CAVE_VINES, &[("berries", "true")])?;
    Ok([
        &Block::TWISTING_VINES,
        &Block::WEEPING_VINES,
        &Block::CAVE_VINES,
    ]
    .into_iter()
    .flat_map(|block| {
        block
            .states
            .iter()
            .filter(move |state| state.id != block.default_state.id && state.id != berries)
    })
    .map(|state| state.id.as_u16())
    .collect())
}

fn leaf_states(blocks: &[&Block], waterlogged: bool) -> Result<Vec<u16>> {
    let mut states = Vec::new();
    let wet = boolean(waterlogged);
    for block in blocks {
        let reserved = state_with(block, &[("persistent", "true"), ("waterlogged", wet)])?;
        let water = block
            .parse_property("waterlogged", wet)
            .map_err(|error| format!("{}: waterlogged: {error:?}", block.name))?;
        states.extend(
            block
                .states
                .iter()
                .filter(|state| {
                    state.id != reserved && block.apply_properties(state.id, &[water]) == state.id
                })
                .map(|state| state.id.as_u16()),
        );
    }
    Ok(states)
}

fn copper_states(blocks: [&Block; 4], properties: &[(&str, &str)]) -> Result<Vec<u16>> {
    blocks
        .into_iter()
        .map(|block| Ok(state_with(block, properties)?.as_u16()))
        .collect()
}

fn sculk_states(active: bool, waterlogged: bool) -> Result<Vec<u16>> {
    let phases: &[&str] = if active {
        &["active"]
    } else {
        &["inactive", "cooldown"]
    };
    let mut states = Vec::new();
    for facing in [
        None,
        Some("north"),
        Some("east"),
        Some("south"),
        Some("west"),
    ] {
        for &phase in phases {
            for power in 1..=15 {
                let power = power.to_string();
                let properties = [
                    ("sculk_sensor_phase", phase),
                    ("waterlogged", boolean(waterlogged)),
                    ("power", &power),
                    ("facing", facing.unwrap_or("")),
                ];
                let (block, count) = if facing.is_some() {
                    (&Block::CALIBRATED_SCULK_SENSOR, 4)
                } else {
                    (&Block::SCULK_SENSOR, 3)
                };
                states.push(state_with(block, &properties[..count])?.as_u16());
            }
        }
    }
    Ok(states)
}

fn trapdoor_states(half: &str, waterlogged: bool) -> Result<Vec<u16>> {
    let mut states = Vec::new();
    for facing in ["north", "east", "south", "west"] {
        for (blocks, powered) in [
            (
                &[
                    &Block::COPPER_TRAPDOOR,
                    &Block::EXPOSED_COPPER_TRAPDOOR,
                    &Block::WEATHERED_COPPER_TRAPDOOR,
                    &Block::OXIDIZED_COPPER_TRAPDOOR,
                ][..],
                false,
            ),
            (
                &[
                    &Block::ACACIA_TRAPDOOR,
                    &Block::BAMBOO_TRAPDOOR,
                    &Block::BIRCH_TRAPDOOR,
                    &Block::CHERRY_TRAPDOOR,
                    &Block::CRIMSON_TRAPDOOR,
                    &Block::DARK_OAK_TRAPDOOR,
                    &Block::JUNGLE_TRAPDOOR,
                    &Block::MANGROVE_TRAPDOOR,
                    &Block::OAK_TRAPDOOR,
                    &Block::SPRUCE_TRAPDOOR,
                    &Block::WARPED_TRAPDOOR,
                    &Block::PALE_OAK_TRAPDOOR,
                    &Block::POPLAR_TRAPDOOR,
                    &Block::WAXED_COPPER_TRAPDOOR,
                    &Block::WAXED_EXPOSED_COPPER_TRAPDOOR,
                    &Block::WAXED_WEATHERED_COPPER_TRAPDOOR,
                    &Block::WAXED_OXIDIZED_COPPER_TRAPDOOR,
                    &Block::IRON_TRAPDOOR,
                ][..],
                true,
            ),
        ] {
            for block in blocks {
                states.push(
                    state_with(
                        block,
                        &[
                            ("facing", facing),
                            ("half", half),
                            ("open", "false"),
                            ("powered", boolean(powered)),
                            ("waterlogged", boolean(waterlogged)),
                        ],
                    )?
                    .as_u16(),
                );
            }
        }
    }
    Ok(states)
}

fn bar_states(model: &str) -> Result<Vec<u16>> {
    let dry = model.strip_suffix("_waterlogged");
    let connections = BAR_CONNECTIONS
        .iter()
        .position(|name| *name == dry.unwrap_or(model))
        .ok_or_else(|| format!("tipo de modelo de Filament bars_{model} fuera del contrato"))?;
    let properties = [
        ("north", connections & 1 != 0),
        ("south", connections & 2 != 0),
        ("west", connections & 4 != 0),
        ("east", connections & 8 != 0),
        ("waterlogged", dry.is_some()),
    ];
    copper_states(
        [
            &Block::WAXED_COPPER_BARS,
            &Block::WAXED_EXPOSED_COPPER_BARS,
            &Block::WAXED_WEATHERED_COPPER_BARS,
            &Block::WAXED_OXIDIZED_COPPER_BARS,
        ],
        &properties.map(|(key, set)| (key, boolean(set))),
    )
}

/// The state Filament shows for block states without a model: `test_block[mode=fail]`.
fn error_state() -> Result<u16> {
    let block = &Block::TEST_BLOCK;
    let fail = block
        .parse_property("mode", "fail")
        .map_err(|_| "test_block sin modo fail")?;
    Ok(block
        .apply_properties(block.default_state.id, &[fail])
        .as_u16())
}

/// Polymer's state requests, which Filament makes per block in resource order.
#[derive(Default)]
struct Allocator {
    free: HashMap<String, std::collections::VecDeque<u16>>,
    models: HashMap<(String, BlockModel), u16>,
    empty: HashMap<String, u16>,
    /// Generated states taken from the free lists, in request order.
    taken: Vec<u16>,
}

impl Allocator {
    fn slots(&mut self, model_type: &str) -> Result<&mut std::collections::VecDeque<u16>> {
        if !self.free.contains_key(model_type) {
            self.free
                .insert(model_type.to_owned(), usable_states(model_type)?.into());
        }
        Ok(self
            .free
            .get_mut(model_type)
            .expect("pool just initialized"))
    }

    fn request(&mut self, model_type: &str, model: &BlockModel, empty: bool) -> Result<u16> {
        if empty {
            return self.request_empty(model_type);
        }
        let key = (model_type.to_owned(), model.clone());
        if let Some(&state) = self.models.get(&key) {
            return Ok(state);
        }
        // Polymer keeps one slot free until the first virtual model of this type.
        let reserve = usize::from(!self.empty.contains_key(model_type));
        let slots = self.slots(model_type)?;
        let state = (slots.len() > reserve)
            .then(|| slots.pop_front())
            .flatten()
            .ok_or_else(|| format!("tipo de modelo {model_type} agotado"))?;
        self.models.insert(key, state);
        self.taken.push(state);
        Ok(state)
    }

    fn request_empty(&mut self, model_type: &str) -> Result<u16> {
        if let Some(&state) = self.empty.get(model_type) {
            return Ok(state);
        }
        let preferred = if model_type == "vines" {
            Some(Block::TWISTING_VINES.id)
        } else if model_type.starts_with("trapdoor_") {
            Some(Block::IRON_TRAPDOOR.id)
        } else {
            None
        };
        let slots = self.slots(model_type)?;
        let state = preferred
            .and_then(|id| {
                slots.iter().rposition(|&state| {
                    Block::from_state_id(BlockStateId::new_or_air(state)).id == id
                })
            })
            .and_then(|index| slots.remove(index))
            .or_else(|| slots.pop_back())
            .ok_or_else(|| format!("tipo de modelo {model_type} sin estado vacío"))?;
        self.empty.insert(model_type.to_owned(), state);
        self.taken.push(state);
        Ok(state)
    }
}

/// Value of `key` in a generated state.
fn property(state: u16, key: &str) -> Option<&'static str> {
    let id = BlockStateId::from_raw(state)?;
    Block::from_state_id(id)
        .properties(id)?
        .to_props()
        .into_iter()
        .find(|prop| prop.key_str() == key)
        .map(|prop| prop.value_str())
}

/// `base` with the listed property values.
fn with_values(block: &'static Block, base: BlockStateId, values: &[(&str, &str)]) -> Result<u16> {
    let props = values
        .iter()
        .map(|(key, value)| {
            block
                .parse_property(key, value)
                .map_err(|_| format!("{}[{key}={value}] no existe", block.name))
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(block.apply_properties(base, &props).as_u16())
}

/// What a real generated block shows once Polymer handed its state to a registered one:
/// `BlockResourceCreator::requestBlockImpl` and `DefaultModelData.SPECIAL_REMAPS`.
fn shown_instead(state: u16) -> Result<u16> {
    let id = BlockStateId::from_raw(state).ok_or("estado inexistente")?;
    let block = Block::from_state_id(id);
    let base = block.default_state.id;
    let waterlogged = property(state, "waterlogged");
    if block.id == Block::CAVE_VINES.id {
        let berries = property(state, "berries").ok_or("cave_vines sin berries")?;
        return with_values(block, base, &[("berries", berries)]);
    }
    let mut values = Vec::new();
    if property(state, "persistent").is_some() {
        values.push(("persistent", "true"));
    }
    if let Some(waterlogged) = waterlogged {
        values.push(("waterlogged", waterlogged));
    }
    with_values(block, base, &values)
}

fn base_block(id: &str) -> Result<&'static Block> {
    Block::from_name(id)
        .filter(|block| !block.is_dynamic())
        .ok_or_else(|| format!("block_base {id} no es un bloque vanilla").into())
}

fn registration(block: &FilamentBlock) -> Result<BlockRegistration> {
    let properties = &block.properties;
    let base = base_block(&properties.block_base)?;
    let (namespace, path) = block.id.split_once(':').expect("namespaced id");
    let hardness = properties.destroy_time.unwrap_or(0.0);
    let mut state_properties = Vec::new();
    let mut default_state = Vec::new();
    if block.horizontal_facing {
        state_properties.push(PropertyDefinition {
            name: "facing".into(),
            kind: PropertyKind::Enum(FACINGS.iter().map(|f| (*f).into()).collect()),
        });
    }
    if let Some(deco) = &block.decoration {
        if let Some(footprint) = &deco.footprint {
            use pumpkin_hybrid_compat::worldgen::filament::DecorationFacing;
            if !deco.seats.is_empty() || deco.break_execute.is_some() {
                return Err(
                    "seat y break_execute en decoraciones de varios bloques están pendientes"
                        .into(),
                );
            }
            let count = footprint.offsets(DecorationFacing::South).len();
            state_properties.push(PropertyDefinition {
                name: super::filament_footprint::PART.into(),
                kind: PropertyKind::Int {
                    min: 0,
                    max: u8::try_from(count - 1).map_err(
                        |_| "el registro de bloques admite hasta 256 partes de una decoración",
                    )?,
                },
            });
        }
        state_properties.push(PropertyDefinition {
            name: "attachment".into(),
            kind: PropertyKind::Enum(
                ["up", "down", "north", "south", "west", "east"]
                    .into_iter()
                    .map(str::to_owned)
                    .collect(),
            ),
        });
        if deco.waterlogged {
            state_properties.push(PropertyDefinition {
                name: "waterlogged".into(),
                kind: PropertyKind::Bool,
            });
            default_state.push(("waterlogged".into(), "false".into()));
        }
    }
    Ok(BlockRegistration {
        key: block.id.clone(),
        properties: state_properties,
        default_state,
        hardness,
        // Vanilla `Properties::explosionResistance` clamps negative values to zero.
        blast_resistance: properties.explosion_resistance.unwrap_or(hardness).max(0.0),
        requires_correct_tool: properties.requires_tool,
        sound_type: base
            .default_state
            .get_sound_type()
            .name
            .to_ascii_lowercase(),
        luminance: properties.light_emission.unwrap_or(0).min(15),
        can_occlude: !properties.transparent,
        replaceable: properties.replaceable,
        map_color: base.map_color,
        collision_shape: if properties.collision {
            ShapeDefinition::FullCube
        } else {
            ShapeDefinition::Empty
        },
        selection_shape: ShapeDefinition::FullCube,
        connect_rules: Vec::new(),
        drops: if block.decoration.as_ref().is_some_and(|deco| deco.drops)
            && properties.loot_table.is_none()
        {
            BlockDrops::SelfItem
        } else {
            BlockDrops::LootTable(
                properties
                    .loot_table
                    .clone()
                    .unwrap_or_else(|| format!("{namespace}:blocks/{path}")),
            )
        },
        tags: block.block_tags.clone(),
    })
}

/// The registered state of `key`: `default`, or `property=value` pairs.
fn state_of(block: &'static Block, definition: &FilamentBlock, key: &str) -> Result<u16> {
    if key == "default" {
        return Ok(block.default_state.id.as_u16());
    }
    let mut facing = None;
    for pair in key.split(',') {
        match pair.split_once('=') {
            Some(("facing", value)) if definition.horizontal_facing => {
                facing = FACINGS.iter().position(|f| *f == value);
            }
            _ => facing = None,
        }
        if facing.is_none() {
            return Err(format!("estado {key} desconocido en {}", definition.id).into());
        }
    }
    let index = facing.ok_or_else(|| format!("estado {key} vacío en {}", definition.id))?;
    Ok(block.states[index].id.as_u16())
}

/// What clients see in place of the registered blocks and their items.
#[derive(Default)]
pub(super) struct ClientView {
    /// Registered state and the generated state clients receive.
    pub states: Vec<(u16, u16)>,
    /// Registered item and how clients see it.
    pub items: Vec<(u16, ClientItem)>,
    /// Generated states handed to registered blocks and what real blocks show instead.
    pub taken: Vec<(u16, u16)>,
}

/// Vanilla `Util::makeDescriptionId` for an item.
fn item_name(id: &str) -> String {
    let (namespace, path) = id.split_once(':').expect("namespaced id");
    format!("item.{namespace}.{}", path.replace('/', "."))
}

/// Registers the blocks and their items.
pub(super) fn register(
    jars: Vec<(PathBuf, BTreeMap<String, FilamentBlock>)>,
    entities: &mut Vec<DynamicBlockEntityRegistration>,
) -> Result<ClientView> {
    let mut definitions: BTreeMap<String, (PathBuf, FilamentBlock)> = BTreeMap::new();
    for (jar, blocks) in jars {
        for (path, block) in blocks {
            if let Some((previous, _)) = definitions.get(&path) {
                return Err(format!(
                    "{}: {path} ya se declara en {}",
                    jar.display(),
                    previous.display()
                )
                .into());
            }
            definitions.insert(path, (jar.clone(), block));
        }
    }
    let error = error_state()?;
    let mut allocator = Allocator::default();
    let mut view = ClientView::default();
    let total = definitions.len();
    let mut areas: HashMap<BlockId, AreaExecute> = HashMap::new();
    let mut decorations: HashMap<BlockId, (Decoration, &'static Item)> = HashMap::new();
    let mut containers = Vec::new();
    for (path, (jar, definition)) in definitions {
        let fail =
            |error: Box<dyn std::error::Error>| format!("{}: {path}: {error}", jar.display());
        let block = Block::register_dynamic(registration(&definition).map_err(fail)?)
            .map_err(|e| fail(e.to_string().into()))?;
        if let Some(flammable) = definition.flammable {
            Block::set_dynamic_flammable(&definition.id, flammable.spread, flammable.burn)
                .map_err(|e| fail(e.to_string().into()))?;
        }
        let mut placement = Vec::new();
        if definition.horizontal_facing {
            placement.push(PlacementRule {
                property: "facing".into(),
                source: PlacementSource::HorizontalFacing,
                opposite: true,
            });
        }
        if let Some(deco) = &definition.decoration {
            placement.push(PlacementRule {
                property: "attachment".into(),
                source: PlacementSource::ClickedFace,
                opposite: false,
            });
            if deco.waterlogged {
                placement.push(PlacementRule {
                    property: "waterlogged".into(),
                    source: PlacementSource::InWater,
                    opposite: false,
                });
            }
        }
        if !placement.is_empty() {
            Block::set_dynamic_placement_rules(&definition.id, placement)
                .map_err(|e| fail(e.to_string().into()))?;
        }
        // `SimpleBlockItem`: Filament shows it as paper with the item's own model and name.
        let item = Item::register_dynamic(ItemRegistration {
            key: definition.id.clone(),
            components: Vec::new(),
            max_stack_size: Some(definition.properties.stack_size),
        })
        .map_err(|e| fail(format!("{e:?}").into()))?;
        Block::link_dynamic_item(&definition.id, item.id)
            .map_err(|e| fail(e.to_string().into()))?;
        view.items.push((
            item.id,
            ClientItem {
                item: &Item::PAPER,
                model: definition.id.clone(),
                name: item_name(&definition.id),
            },
        ));
        let mut shown = HashMap::new();
        for (key, model) in definition.request_order() {
            let state = state_of(block, &definition, key).map_err(fail)?;
            if let Some(model_type) = definition.model_type(key) {
                let client = allocator
                    .request(&model_type, model, definition.properties.r#virtual)
                    .map_err(fail)?;
                shown.insert(state, client);
            }
        }
        for state in block.states {
            let masked = if let Some(deco) = &definition.decoration {
                let wet = deco.waterlogged
                    && block.properties(state.id).is_some_and(|props| {
                        props.to_props().iter().any(|prop| {
                            prop.key_str() == "waterlogged" && prop.value_str() == "true"
                        })
                    });
                if deco.footprint.is_some() {
                    Block::BARRIER
                        .set_waterlogged(Block::BARRIER.default_state.id, wet)
                        .unwrap_or(Block::BARRIER.default_state.id)
                } else if wet {
                    Block::WATER.default_state.id
                } else {
                    Block::AIR.default_state.id
                }
                .as_u16()
            } else {
                shown.get(&state.id.as_u16()).copied().unwrap_or(error)
            };
            view.states.push((state.id.as_u16(), masked));
        }
        if let Some(area) = definition.area_execute
            && area.enabled
            && area.interval > 0
        {
            areas.insert(block.id, area);
        }
        if let Some(decoration) = definition.decoration {
            if let Some(container) = &decoration.container {
                containers.push((block, container.clone()));
            }
            decorations.insert(block.id, (decoration, item));
        }
    }
    let block_count = total - decorations.len();
    if block_count != 0 {
        println!("Bloques Filament: {block_count}");
    }
    if !decorations.is_empty() {
        println!("Decoraciones Filament: {}", decorations.len());
    }
    super::filament_areas::install(areas, decorations)?;
    super::filament_containers::register(containers, entities)?;
    view.taken = allocator
        .taken
        .iter()
        .map(|&state| Ok((state, shown_instead(state)?)))
        .collect::<Result<_>>()?;
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_models_share_the_last_twisting_vine_state() {
        let first: BlockModel = serde_json::from_str(r#""example:block/first""#).unwrap();
        let second: BlockModel = serde_json::from_str(r#""example:block/second""#).unwrap();
        let mut allocator = Allocator::default();
        assert_eq!(allocator.request("vines", &first, true).unwrap(), 24386);
        assert_eq!(allocator.request("vines", &second, true).unwrap(), 24386);
        assert_eq!(allocator.request("vines", &first, false).unwrap(), 24362);
        assert_eq!(allocator.request("vines", &second, false).unwrap(), 24363);
    }

    #[test]
    fn polymer_bar_slots_match_minecraft_states() {
        let north_south = usable_states("bars_north_south").unwrap();
        let east_west = usable_states("bars_east_west").unwrap();
        let flooded_east_west = usable_states("bars_east_west_waterlogged").unwrap();
        assert_eq!(north_south.len(), 4);
        assert_eq!(east_west.len(), 4);
        assert_eq!(flooded_east_west.len(), 4);
        assert_eq!(north_south[0], 9871);
        assert_eq!(east_west[0], 9866);
        assert_ne!(east_west[0], flooded_east_west[0]);
        assert!(usable_states("bars_north_north").is_err());
        let mut states = std::collections::HashSet::new();
        for shape in BAR_CONNECTIONS {
            for suffix in ["", "_waterlogged"] {
                let pool = usable_states(&format!("bars_{shape}{suffix}")).unwrap();
                assert_eq!(pool.len(), 4);
                for state in pool {
                    assert!(states.insert(state));
                }
            }
        }
    }
}
