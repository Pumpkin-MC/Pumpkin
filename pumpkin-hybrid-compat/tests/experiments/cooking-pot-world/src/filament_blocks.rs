//! Registers Filament blocks and the vanilla states Polymer shows clients in their place.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use pumpkin_data::block_registry::{
    BlockDrops, BlockRegistration, PlacementRule, PlacementSource, PropertyDefinition,
    PropertyKind, ShapeDefinition,
};
use pumpkin_data::block_state::BlockStateId;
use pumpkin_data::client_items::ClientItem;
use pumpkin_data::item::Item;
use pumpkin_data::item_registry::ItemRegistration;
use pumpkin_data::{Block, BlockId};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::filament::{AreaExecute, BlockModel, FilamentBlock},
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

/// Value of `key` in a generated state.
fn property(state: u16, key: &str) -> Option<&'static str> {
    use pumpkin_data::block_properties::BlockProperties as _;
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

/// Every state of `blocks` in id order, which is vanilla's possible-state order.
fn states_of<'a>(blocks: &'a [&'static Block]) -> impl Iterator<Item = (&'static Block, u16)> + 'a {
    blocks.iter().flat_map(|&block| {
        block
            .states
            .iter()
            .map(move |state| (block, state.id.as_u16()))
    })
}

/// The generated states Polymer hands out for a model type, in `DefaultModelData`'s order.
fn usable_states(model_type: &str) -> Result<Vec<u16>> {
    if let Some(bars) = model_type.strip_prefix("bars_") {
        return bar_states(bars);
    }
    let not_default =
        |(block, state): &(&'static Block, u16)| *state != block.default_state.id.as_u16();
    match model_type {
        // Every note block and target state except the default ones. The remaining sources of
        // full blocks are only needed beyond these 1364 states.
        "full_block" => Ok(states_of(&[&Block::NOTE_BLOCK, &Block::TARGET])
            .filter(not_default)
            .map(|(_, state)| state)
            .collect()),
        "vines" => {
            let mut states: Vec<u16> = states_of(&[&Block::TWISTING_VINES, &Block::WEEPING_VINES])
                .filter(not_default)
                .map(|(_, state)| state)
                .collect();
            let cave = &Block::CAVE_VINES;
            let berries = with_values(cave, cave.default_state.id, &[("berries", "true")])?;
            states.extend(
                states_of(&[cave])
                    .map(|(_, state)| state)
                    .filter(|&state| state != cave.default_state.id.as_u16() && state != berries),
            );
            Ok(states)
        }
        "leaves" => {
            let mut states = Vec::new();
            for block in [
                &Block::AZALEA_LEAVES,
                &Block::FLOWERING_AZALEA_LEAVES,
                &Block::BIRCH_LEAVES,
                &Block::SPRUCE_LEAVES,
                &Block::PALE_OAK_LEAVES,
                &Block::YELLOW_POPLAR_LEAVES,
                &Block::ORANGE_POPLAR_LEAVES,
                &Block::RED_POPLAR_LEAVES,
            ] {
                let persistent =
                    with_values(block, block.default_state.id, &[("persistent", "true")])?;
                states.extend(
                    states_of(&[block])
                        .map(|(_, state)| state)
                        .filter(|&state| property(state, "waterlogged") != Some("true"))
                        .filter(|&state| state != persistent),
                );
            }
            Ok(states)
        }
        other => Err(format!("tipo de modelo de Filament {other} fuera del contrato").into()),
    }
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
    [
        &Block::WAXED_COPPER_BARS,
        &Block::WAXED_EXPOSED_COPPER_BARS,
        &Block::WAXED_WEATHERED_COPPER_BARS,
        &Block::WAXED_OXIDIZED_COPPER_BARS,
    ]
    .into_iter()
    .map(|block| {
        let values = properties
            .into_iter()
            .map(|(key, set)| {
                block
                    .parse_property(key, if set { "true" } else { "false" })
                    .map_err(|error| format!("{}: {key}: {error:?}", block.name))
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        Ok(block
            .apply_properties(block.default_state.id, &values)
            .as_u16())
    })
    .collect()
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
}

impl Allocator {
    /// The state for `model`, and whether this request took it from the free states.
    fn request(&mut self, model_type: &str, model: &BlockModel) -> Result<(u16, bool)> {
        let key = (model_type.to_owned(), model.clone());
        if let Some(&state) = self.models.get(&key) {
            return Ok((state, false));
        }
        if !self.free.contains_key(model_type) {
            self.free
                .insert(model_type.to_owned(), usable_states(model_type)?.into());
        }
        let state = self
            .free
            .get_mut(model_type)
            .and_then(std::collections::VecDeque::pop_front)
            .ok_or_else(|| format!("tipo de modelo {model_type} agotado"))?;
        self.models.insert(key, state);
        Ok((state, true))
    }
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
    Ok(BlockRegistration {
        key: block.id.clone(),
        properties: if block.horizontal_facing {
            vec![PropertyDefinition {
                name: "facing".into(),
                kind: PropertyKind::Enum(FACINGS.iter().map(|f| (*f).into()).collect()),
            }]
        } else {
            Vec::new()
        },
        default_state: Vec::new(),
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
        drops: BlockDrops::LootTable(
            properties
                .loot_table
                .clone()
                .unwrap_or_else(|| format!("{namespace}:blocks/{path}")),
        ),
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
    for (path, (jar, definition)) in definitions {
        let fail =
            |error: Box<dyn std::error::Error>| format!("{}: {path}: {error}", jar.display());
        if definition.properties.r#virtual {
            // Polymer gives virtual blocks a shared empty state and Filament draws them with display
            // entities, which the host does not reproduce yet.
            return Err(fail(
                "bloque virtual de Filament fuera del contrato: requiere entidades de visualización"
                    .into(),
            )
            .into());
        }
        let block = Block::register_dynamic(registration(&definition).map_err(fail)?)
            .map_err(|e| fail(e.to_string().into()))?;
        if let Some(flammable) = definition.flammable {
            Block::set_dynamic_flammable(&definition.id, flammable.spread, flammable.burn)
                .map_err(|e| fail(e.to_string().into()))?;
        }
        if definition.horizontal_facing {
            Block::set_dynamic_placement_rules(
                &definition.id,
                vec![PlacementRule {
                    property: "facing".into(),
                    source: PlacementSource::HorizontalFacing,
                    opposite: true,
                }],
            )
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
                let (client, fresh) = allocator.request(&model_type, model).map_err(fail)?;
                if fresh {
                    view.taken
                        .push((client, shown_instead(client).map_err(fail)?));
                }
                shown.insert(state, client);
            }
        }
        for state in block.states {
            let state = state.id.as_u16();
            view.states
                .push((state, shown.get(&state).copied().unwrap_or(error)));
        }
        if let Some(area) = definition.area_execute
            && area.enabled
            && area.interval > 0
        {
            areas.insert(block.id, area);
        }
    }
    if total != 0 {
        println!("Bloques Filament: {total}");
    }
    super::filament_areas::install(areas)?;
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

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
