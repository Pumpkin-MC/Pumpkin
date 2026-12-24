//! Ore Growth 1.2.0, which the host runs natively for the pinned JAR with what it uses of
//! SuperMartijn642's Core Lib (its recipe conditions) and Config Lib (its TOML file): the two
//! crystal blocks and their items, the `oregrowth:ore_growth` recipes, the random ticks its
//! mixin on `BlockStateBase` gives the ores of a recipe, the crystals' growth, shape updates and
//! drops. The three JARs' licenses are «All rights reserved»: the texts are read from them.

use pumpkin_core::{
    block::{
        BLOCK_DROPS_HOOK, BlockBehaviour, CanPlaceAtArgs, GetComparatorOutputArgs,
        GetStateForNeighborUpdateArgs, OnPlaceArgs, RandomTickArgs,
    },
    world::{RANDOM_TICK_HOOK, World, loot::LootContextParameters},
};
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId,
    block_registry::{
        BlockDrops, BlockRegistration, PropertyDefinition, PropertyKind, ShapeDefinition,
    },
    item::Item,
    item_registry::ItemRegistration,
    tag::Taggable,
};
use pumpkin_hybrid_compat::{
    Result,
    aot::config_lib::{self, Kind},
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

const CRYSTAL: &str = "oregrowth:ore_growth";
const COMPLETE: &str = "oregrowth:complete_ore_growth";
/// `Direction.values()`, the order of `facing` and of the random side.
const DIRECTIONS: [(&str, BlockDirection); 6] = [
    ("down", BlockDirection::Down),
    ("up", BlockDirection::Up),
    ("north", BlockDirection::North),
    ("south", BlockDirection::South),
    ("west", BlockDirection::West),
    ("east", BlockDirection::East),
];

/// A drop of a recipe: its stages, chance and an item stack or a loot table.
#[derive(Debug)]
struct Drop {
    min_stage: u8,
    max_stage: u8,
    chance: f64,
    result: DropResult,
}

#[derive(Debug)]
enum DropResult {
    Item(&'static Item, u8),
    LootTable(String),
}

/// An `oregrowth:ore_growth` recipe.
#[derive(Debug)]
struct Recipe {
    stages: u8,
    spawn_chance: f64,
    growth_chance: f64,
    drops: Vec<Drop>,
}

/// What the host keeps: the config's scalars, the recipes by base block and the two blocks.
struct OreGrowth {
    spawn_scalar: f64,
    growth_scalar: f64,
    recipes: HashMap<u16, Arc<Recipe>>,
    crystal: &'static Block,
    complete: &'static Block,
}

static ORE_GROWTH: OnceLock<OreGrowth> = OnceLock::new();

/// Finds the pinned JARs in `mods/` and installs Ore Growth: `None` without them.
/// The states it makes tick at random come last.
pub(super) fn install_from_mods() -> Result<(Vec<(BlockId, Arc<dyn BlockBehaviour>)>, HashSet<pumpkin_data::RawBlockStateId>)> {
    let folder = std::env::current_dir()?.join("mods");
    let Ok(entries) = fs::read_dir(&folder) else {
        return Ok(Default::default());
    };
    let mut pinned: BTreeMap<&'static str, PathBuf> = BTreeMap::new();
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_none_or(|extension| extension != "jar") {
            continue;
        }
        let hash = pumpkin_hybrid_compat::checksum::digest(fs::File::open(&path)?)?;
        if let Some(role) = pumpkin_hybrid_compat::worldgen::host_runtime(&hash)
            && matches!(
                role,
                "oregrowth" | "supermartijn642configlib" | "supermartijn642corelib"
            )
        {
            pinned.insert(role, path);
        }
    }
    let Some(jar) = pinned.get("oregrowth") else {
        return Ok(Default::default());
    };
    let config_lib = pinned
        .get("supermartijn642configlib")
        .ok_or("Ore Growth sin la Config Lib fijada")?;
    pinned
        .get("supermartijn642corelib")
        .ok_or("Ore Growth sin la Core Lib fijada")?;
    install(jar, config_lib, &folder).map_err(|error| format!("Ore Growth: {error}").into())
}

fn install(
    jar: &Path,
    config_lib: &Path,
    mods: &Path,
) -> Result<(Vec<(BlockId, Arc<dyn BlockBehaviour>)>, HashSet<pumpkin_data::RawBlockStateId>)> {
    let config = config_lib::read(jar, "com/supermartijn642/oregrowth/OreGrowthConfig")?;
    let hints = config_lib::hints(config_lib)?;
    let values = load_config(&config, &hints)?;
    let number = |name: &str| match values.get(name) {
        Some(Setting::Double(value)) => Ok(*value),
        _ => Err(format!("opción {name} ausente")),
    };
    let enable_recipes = matches!(values.get("enableRecipes"), Some(Setting::Bool(true)));
    let crystal = register_block(CRYSTAL)?;
    let complete = register_block(COMPLETE)?;
    let loaded = pumpkin_hybrid_compat::jar_reader::fabric_mod_ids(mods);
    let recipes = read_recipes(jar, enable_recipes, &loaded)?;
    let mut ticking: HashSet<pumpkin_data::RawBlockStateId> = HashSet::new();
    for block in [crystal, complete] {
        let info = block.dynamic_info().ok_or("bloque sin registro dinámico")?;
        let base = info.base_state_id();
        ticking.extend(base..base + pumpkin_data::RawBlockStateId::from(info.state_count()));
    }
    for &id in recipes.keys() {
        let block = Block::from_id(BlockId::new_or_air(id));
        ticking.extend(block.states.iter().map(|state| state.id.as_raw()));
    }
    ORE_GROWTH
        .set(OreGrowth {
            spawn_scalar: number("spawnChanceScalar")?,
            growth_scalar: number("growthChanceScalar")?,
            recipes,
            crystal,
            complete,
        })
        .map_err(|_| "Ore Growth ya está instalado")?;
    RANDOM_TICK_HOOK
        .set(Box::new(random_tick))
        .map_err(|_| "ya hay un gancho de ticks aleatorios")?;
    BLOCK_DROPS_HOOK
        .set(Box::new(drops))
        .map_err(|_| "ya hay un gancho de botín de bloques")?;
    for key in [CRYSTAL, COMPLETE] {
        let item = Item::register_dynamic(ItemRegistration {
            key: key.to_owned(),
            components: Vec::new(),
            max_stack_size: Some(64),
        })
        .map_err(|error| format!("objeto {key}: {error:?}"))?;
        Block::link_dynamic_item(key, item.id)
            .map_err(|error| format!("objeto {key}: {error:?}"))?;
    }
    println!(
        "Ore Growth: {} recetas, {} bloques base",
        ORE_GROWTH.get().map_or(0, |state| state
            .recipes
            .values()
            .map(Arc::as_ptr)
            .collect::<BTreeSet<_>>()
            .len()),
        ORE_GROWTH.get().map_or(0, |state| state.recipes.len())
    );
    let behaviours: Vec<(BlockId, Arc<dyn BlockBehaviour>)> = vec![
        (crystal.id, Arc::new(Crystal { complete: false })),
        (complete.id, Arc::new(Crystal { complete: true })),
    ];
    Ok((behaviours, ticking))
}

fn register_block(key: &str) -> Result<&'static Block> {
    let names = |values: &[&str]| {
        PropertyKind::Enum(values.iter().map(|&value| value.to_owned()).collect())
    };
    let property = |name: &str, kind: PropertyKind| PropertyDefinition {
        name: name.to_owned(),
        kind,
    };
    Block::register_dynamic(BlockRegistration {
        key: key.to_owned(),
        properties: vec![
            property("stage", PropertyKind::Int { min: 1, max: 4 }),
            property("facing", names(&DIRECTIONS.map(|(name, _)| name))),
            property("waterlogged", PropertyKind::Bool),
            property("requires_tool_for_drops", PropertyKind::Bool),
            property(
                "harvest_tool",
                names(&["none", "axe", "hoe", "pickaxe", "shovel"]),
            ),
            property("tool_tier", names(&["none", "stone", "iron", "diamond"])),
        ],
        default_state: vec![
            ("stage".to_owned(), "1".to_owned()),
            ("facing".to_owned(), "down".to_owned()),
            ("waterlogged".to_owned(), "false".to_owned()),
            ("requires_tool_for_drops".to_owned(), "false".to_owned()),
            ("harvest_tool".to_owned(), "none".to_owned()),
            ("tool_tier".to_owned(), "none".to_owned()),
        ],
        hardness: 0.5,
        blast_resistance: 0.5,
        requires_correct_tool: false,
        sound_type: "stone".to_owned(),
        luminance: 0,
        can_occlude: true,
        replaceable: false,
        map_color: 0,
        // shortcut: the shape of a crystal depends on its stage, face and a per-position offset;
        // the registry has one shape per block, so this is the largest, upright.
        collision_shape: ShapeDefinition::Boxes(vec![[
            5.1 / 16.0,
            0.0,
            5.1 / 16.0,
            10.9 / 16.0,
            11.0 / 16.0,
            10.9 / 16.0,
        ]]),
        selection_shape: ShapeDefinition::Boxes(vec![[
            5.1 / 16.0,
            0.0,
            5.1 / 16.0,
            10.9 / 16.0,
            11.0 / 16.0,
            10.9 / 16.0,
        ]]),
        connect_rules: Vec::new(),
        // `noLootTable()`: the drops come from the recipe, by the drops hook.
        drops: BlockDrops::Nothing,
        tags: Vec::new(),
    })
    .map_err(|error| format!("bloque {key}: {error:?}").into())
}

/// A config value as Config Lib reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Setting {
    Bool(bool),
    Double(f64),
}

/// `ModConfig.initialize`: reads each value (a missing, wrong-typed or out-of-range one takes
/// the default) and writes the whole file back with comments and hints.
fn load_config(
    config: &config_lib::Config,
    hints: &config_lib::Hints,
) -> Result<HashMap<String, Setting>> {
    let path = PathBuf::from("config").join(format!("{}-common.toml", config.modid));
    let read = fs::read_to_string(&path).ok().map(|text| read_toml(&text));
    let mut values = HashMap::new();
    let mut text = String::new();
    for entry in &config.entries {
        let found = read.as_ref().and_then(|table| table.get(&entry.name));
        let (value, hint) = match entry.kind {
            Kind::Bool(default) => (
                Setting::Bool(match found {
                    Some(Toml::Bool(bit)) => *bit,
                    _ => default,
                }),
                hints.boolean.replace('\u{1}', &default.to_string()),
            ),
            Kind::Double { default, min, max } => {
                let number = match found {
                    Some(Toml::Int(number)) => Some(*number as f64),
                    Some(Toml::Double(number)) => Some(*number),
                    _ => None,
                };
                let mut hint = hints.double.clone();
                for part in [min, max, default] {
                    hint = hint.replacen('\u{1}', &config_lib::java_double(part), 1);
                }
                (
                    Setting::Double(
                        number
                            .filter(|value| *value >= min && *value <= max)
                            .unwrap_or(default),
                    ),
                    hint,
                )
            }
        };
        if let Some(comment) = &entry.comment {
            text.push_str(&format!("# {}\n", comment.replace('\n', "\n#")));
        }
        text.push_str(&format!("# {hint}\n"));
        let written = match value {
            Setting::Bool(bit) => bit.to_string(),
            Setting::Double(number) => config_lib::java_double(number),
        };
        text.push_str(&format!("{} = {written}\n\n", entry.name));
        values.insert(entry.name.clone(), value);
    }
    fs::create_dir_all("config")?;
    fs::write(&path, text)?;
    Ok(values)
}

#[derive(Debug, PartialEq)]
enum Toml {
    Bool(bool),
    Int(i64),
    Double(f64),
    Text(String),
}

/// The top level `key = value` pairs of a TOML file, as Config Lib's reader gives them; a file
/// it cannot read gives an empty table.
// shortcut: tables, arrays and multi-line strings, which the pinned config never writes, make
// the file unreadable here.
fn read_toml(text: &str) -> HashMap<String, Toml> {
    let mut table = HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return HashMap::new();
        };
        let value = value.split(" #").next().unwrap_or_default().trim();
        let parsed = if value == "true" || value == "false" {
            Toml::Bool(value == "true")
        } else if let Some(text) = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
        {
            Toml::Text(text.to_owned())
        } else if let Ok(number) = value.parse::<i64>() {
            Toml::Int(number)
        } else if let Ok(number) = value.parse::<f64>() {
            Toml::Double(number)
        } else {
            return HashMap::new();
        };
        table.insert(key.trim().trim_matches('"').to_owned(), parsed);
    }
    table
}

/// The recipes in the JAR's `data/oregrowth/recipe`, Core Lib's conditions applied, by base
/// block: recipes in id order, a later one winning a block.
fn read_recipes(
    jar: &Path,
    enable: bool,
    loaded: &BTreeSet<String>,
) -> Result<HashMap<u16, Arc<Recipe>>> {
    let mut files: Vec<(String, Value)> = Vec::new();
    for (path, text) in
        pumpkin_hybrid_compat::aot::dusk_config::read_resources(jar, "data/oregrowth/recipe/")?
    {
        let Some(path) = path.strip_suffix(".json") else {
            continue;
        };
        files.push((format!("oregrowth:{path}"), serde_json::from_str(&text)?));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut by_block = HashMap::new();
    for (id, json) in files {
        let recipe = match json["type"].as_str() {
            Some("supermartijn642corelib:conditional") => {
                let conditions = json["conditions"]
                    .as_array()
                    .ok_or_else(|| format!("{id}: sin condiciones"))?;
                let mut pass = true;
                for condition in conditions {
                    pass &= test(condition, enable, loaded)
                        .map_err(|error| format!("{id}: {error}"))?;
                }
                if !pass {
                    continue;
                }
                &json["recipe"]
            }
            _ => &json,
        };
        if recipe["type"] != "oregrowth:ore_growth" {
            return Err(format!("{id}: tipo de receta sin modelo").into());
        }
        // A recipe that fails to parse is left out, as the recipe manager logs and skips it.
        match parse(recipe) {
            Ok((bases, parsed)) => {
                let parsed = Arc::new(parsed);
                for base in bases {
                    by_block.insert(base, parsed.clone());
                }
            }
            Err(error) => tracing::error!("Ore Growth: {id}: {error}"),
        }
    }
    Ok(by_block)
}

/// A Core Lib condition.
fn test(
    condition: &Value,
    enable: bool,
    loaded: &BTreeSet<String>,
) -> std::result::Result<bool, String> {
    let kind = condition["type"]
        .as_str()
        .or_else(|| condition["condition"].as_str());
    match kind {
        Some("oregrowth:default_recipes") => Ok(enable),
        Some("supermartijn642corelib:mod_loaded") => {
            let modid = condition["modid"].as_str().ok_or("mod_loaded sin modid")?;
            Ok(loaded.contains(modid) || matches!(modid, "minecraft" | "java" | "fabricloader"))
        }
        Some("supermartijn642corelib:not") => Ok(!test(&condition["value"], enable, loaded)?),
        other => Err(format!("condición {other:?} sin modelo")),
    }
}

/// `OreGrowthRecipe.fromJson`: its base blocks and the recipe.
fn parse(json: &Value) -> std::result::Result<(Vec<u16>, Recipe), String> {
    let bases: Vec<&str> = match &json["base"] {
        Value::String(base) => vec![base.as_str()],
        Value::Array(bases) => bases
            .iter()
            .map(|base| {
                base.as_str()
                    .ok_or("Property 'base' must only contain strings!")
            })
            .collect::<std::result::Result<_, _>>()?,
        _ => return Err("Recipe must have array property 'base'!".into()),
    };
    let mut blocks = Vec::new();
    for base in bases {
        if let Some(tag) = base.strip_prefix('#') {
            for name in Block::get_tag_values(tag).unwrap_or_default() {
                if let Some(block) = Block::from_name(name) {
                    blocks.push(block.id.as_u16());
                }
            }
        } else {
            let block =
                Block::from_name(base).ok_or_else(|| format!("Unknown base block '{base}'!"))?;
            if matches!(
                block.id,
                BlockId::AIR | BlockId::CAVE_AIR | BlockId::VOID_AIR
            ) {
                return Err(format!("Got AIR block for base identifier '{base}'!"));
            }
            blocks.push(block.id.as_u16());
        }
    }
    let stages = json["stages"]
        .as_i64()
        .filter(|stages| (1..=4).contains(stages))
        .ok_or("Invalid number of stages")?;
    let spawn_chance = json["spawn_chance"]
        .as_f64()
        .filter(|chance| *chance > 0.0 && *chance <= 1.0)
        .ok_or("Invalid spawn chance")?;
    let growth_chance = json["growth_chance"]
        .as_f64()
        .filter(|chance| *chance > 0.0 && *chance <= 1.0)
        .ok_or("Invalid growth chance")?;
    let stages = u8::try_from(stages).map_err(|_| "stages")?;
    let mut drops = Vec::new();
    if let Some(result) = json.get("result") {
        let id = result["item"]
            .as_str()
            .or_else(|| result["id"].as_str())
            .ok_or("Property 'result' must have string property 'item'")?;
        let count = result["count"]
            .as_u64()
            .filter(|count| *count >= 1)
            .ok_or("Drop property 'count' must be a positive integer!")?;
        let item = Item::from_registry_key(id.strip_prefix("minecraft:").unwrap_or(id))
            .ok_or_else(|| format!("Unknown item '{id}'!"))?;
        drops.push(Drop {
            min_stage: stages,
            max_stage: stages,
            chance: 1.0,
            result: DropResult::Item(item, u8::try_from(count).map_err(|_| "count")?),
        });
    } else {
        for drop in json["drops"]
            .as_array()
            .filter(|drops| !drops.is_empty())
            .ok_or("Recipe must have array property 'drops'!")?
        {
            let (min_stage, max_stage) = match (
                drop.get("stage"),
                drop.get("min_stage"),
                drop.get("max_stage"),
            ) {
                (Some(stage), None, None) => {
                    let stage = stage
                        .as_u64()
                        .filter(|stage| (1..=4).contains(stage))
                        .ok_or("Drop property 'stage' must be between 1 and 4!")?;
                    (stage, stage)
                }
                (None, Some(min), Some(max)) => {
                    let min = min
                        .as_u64()
                        .filter(|stage| (1..=4).contains(stage))
                        .ok_or("min_stage")?;
                    let max = max
                        .as_u64()
                        .filter(|stage| (1..=4).contains(stage))
                        .ok_or("max_stage")?;
                    if min > max {
                        return Err(
                            "Drop property 'min_stage' must be less than 'max_stage'!".into()
                        );
                    }
                    (min, max)
                }
                _ => {
                    return Err(
                        "Drop must either have 'min_stage' and 'max_stage', or 'stage'!".into(),
                    );
                }
            };
            let chance = match drop.get("chance") {
                None => 1.0,
                Some(chance) => chance
                    .as_f64()
                    .filter(|chance| (0.0..=1.0).contains(chance))
                    .ok_or("Drop property 'chance' must be between 0 and 1!")?,
            };
            let result = match (drop.get("item"), drop.get("loot_table")) {
                (Some(item), None) => {
                    let id = item["id"]
                        .as_str()
                        .or_else(|| item["item"].as_str())
                        .ok_or("Drop item without id")?;
                    let count = item["count"].as_u64().unwrap_or(1);
                    let found =
                        Item::from_registry_key(id.strip_prefix("minecraft:").unwrap_or(id))
                            .ok_or_else(|| format!("Unknown item '{id}'!"))?;
                    DropResult::Item(found, u8::try_from(count).map_err(|_| "count")?)
                }
                (None, Some(table)) => {
                    DropResult::LootTable(table.as_str().ok_or("loot_table")?.to_owned())
                }
                _ => return Err("Drop must have either 'item' or 'loot_table'!".into()),
            };
            drops.push(Drop {
                min_stage: u8::try_from(min_stage).map_err(|_| "stage")?,
                max_stage: u8::try_from(max_stage).map_err(|_| "stage")?,
                chance,
                result,
            });
        }
    }
    Ok((
        blocks,
        Recipe {
            stages,
            spawn_chance,
            growth_chance,
            drops,
        },
    ))
}

fn state() -> Option<&'static OreGrowth> {
    ORE_GROWTH.get()
}

fn recipe_for(block: &Block) -> Option<Arc<Recipe>> {
    state()?.recipes.get(&block.id.as_u16()).cloned()
}

/// A crystal's property value, by name.
fn value(id: BlockStateId, name: &str) -> Option<&'static str> {
    let block = Block::from_state_id(id);
    let info = block.dynamic_info()?;
    info.value(info.state_index(id)?, name)
}

fn with(id: BlockStateId, name: &str, value: &str) -> BlockStateId {
    let block = Block::from_state_id(id);
    let Some(info) = block.dynamic_info() else {
        return id;
    };
    info.state_index(id)
        .and_then(|index| info.with_value(index, name, value))
        .map_or(id, |index| {
            BlockStateId::from_raw_or_air(
                info.base_state_id() + pumpkin_data::RawBlockStateId::from(index),
            )
        })
}

fn facing(id: BlockStateId) -> Option<BlockDirection> {
    let name = value(id, "facing")?;
    DIRECTIONS
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, direction)| *direction)
}

fn tagged(block: &Block, tag: &str) -> bool {
    block.is_tagged_with(tag).unwrap_or(false)
}

/// `propertiesForBase`: the tool and tier a base asks for, and whether it needs one.
fn properties_for_base(id: BlockStateId, base: &BlockState) -> BlockStateId {
    let block = Block::from_state_id(base.id);
    let tool = [
        ("minecraft:mineable/pickaxe", "pickaxe"),
        ("minecraft:mineable/axe", "axe"),
        ("minecraft:mineable/shovel", "shovel"),
        ("minecraft:mineable/hoe", "hoe"),
    ]
    .iter()
    .find(|(tag, _)| tagged(block, tag))
    .map_or("none", |(_, tool)| tool);
    let mut tier = [
        ("minecraft:needs_diamond_tool", "diamond"),
        ("minecraft:needs_iron_tool", "iron"),
        ("minecraft:needs_stone_tool", "stone"),
    ]
    .iter()
    .find(|(tag, _)| tagged(block, tag))
    .map_or("none", |(_, tier)| tier);
    if tier == "none" {
        tier = [
            ("minecraft:incorrect_for_iron_tool", "diamond"),
            ("minecraft:incorrect_for_stone_tool", "iron"),
            ("minecraft:incorrect_for_wooden_tool", "stone"),
        ]
        .iter()
        .find(|(tag, _)| tagged(block, tag))
        .map_or("none", |(_, tier)| tier);
    }
    let id = with(
        id,
        "requires_tool_for_drops",
        if base.tool_required() {
            "true"
        } else {
            "false"
        },
    );
    let id = with(id, "harvest_tool", tool);
    with(id, "tool_tier", tier)
}

/// `copyProperties`: the state of `to` with the six values of `from`; both blocks have the same
/// properties, so the index carries over.
fn copy_to(from: BlockStateId, to: &Block) -> BlockStateId {
    let (Some(source), Some(target)) =
        (Block::from_state_id(from).dynamic_info(), to.dynamic_info())
    else {
        return from;
    };
    source.state_index(from).map_or(from, |index| {
        BlockStateId::from_raw_or_air(
            target.base_state_id() + pumpkin_data::RawBlockStateId::from(index),
        )
    })
}

fn is_air(state: &BlockState) -> bool {
    state.is_air()
}

/// `trySpawnOreGrowth`, from the head of a base block's random tick.
fn random_tick(world: &Arc<World>, pos: &BlockPos, id: BlockStateId) {
    let Some(ore) = state() else {
        return;
    };
    let base = BlockState::from_id(id);
    let Some(recipe) = recipe_for(Block::from_state_id(id)) else {
        return;
    };
    if f64::from(rand::random::<f32>()) > recipe.spawn_chance * ore.spawn_scalar {
        return;
    }
    let (_, side) = DIRECTIONS[rand::random_range(0..DIRECTIONS.len())];
    let target = pos.offset(side.to_offset());
    let current = world.get_block_state(&target);
    let current_block = Block::from_state_id(current.id);
    if !is_air(current) && current_block.id != BlockId::WATER {
        return;
    }
    let block = if recipe.stages > 1 {
        ore.crystal
    } else {
        ore.complete
    };
    let opposite = DIRECTIONS
        .iter()
        .find(|(_, direction)| *direction == side.opposite())
        .map_or("down", |(name, _)| name);
    let mut placed = properties_for_base(block.default_state.id, base);
    placed = with(placed, "facing", opposite);
    // A source block of water, not a flowing one.
    let source = current_block.id == BlockId::WATER && current.id == Block::WATER.default_state.id;
    placed = with(placed, "waterlogged", if source { "true" } else { "false" });
    world.set_block_state(&target, placed, BlockFlags::NOTIFY_ALL);
}

/// `OreGrowthBlock.getDrops`: the recipe's drops of the crystal's stage, with their chances.
fn drops(
    world: &Arc<World>,
    block: &Block,
    params: &LootContextParameters,
) -> Option<Vec<ItemStack>> {
    let ore = state()?;
    if block.id != ore.crystal.id && block.id != ore.complete.id {
        return None;
    }
    let state = params.block_state?;
    let origin = params.position?;
    let pos = BlockPos::floored(origin.x, origin.y, origin.z);
    let base = world.get_block_state(&pos.offset(facing(state.id)?.to_offset()));
    let Some(recipe) = recipe_for(Block::from_state_id(base.id)) else {
        return Some(Vec::new());
    };
    let stage: u8 = value(state.id, "stage")?.parse().ok()?;
    let mut items = Vec::new();
    for drop in &recipe.drops {
        if drop.min_stage > stage || drop.max_stage < stage {
            continue;
        }
        if drop.chance < 1.0 && rand::random::<f64>() > drop.chance {
            continue;
        }
        match &drop.result {
            DropResult::Item(item, count) => items.push(ItemStack::new(*count, item)),
            DropResult::LootTable(key) => {
                if let Some(table) = world.get_loot_table(key) {
                    items.extend(pumpkin_core::world::loot::generate_loot_from_handle(
                        &table,
                        rand::random(),
                        params,
                    ));
                }
            }
        }
    }
    Some(items)
}

/// The behaviour of the two crystal blocks.
struct Crystal {
    complete: bool,
}

impl Crystal {
    /// `canSurvive`: the block it faces has a recipe.
    fn survives(
        world: &dyn pumpkin_world::world::BlockAccessor,
        pos: &BlockPos,
        facing: BlockDirection,
    ) -> bool {
        let base = world.get_block_state(&pos.offset(facing.to_offset()));
        recipe_for(Block::from_state_id(base.id)).is_some()
    }
}

impl BlockBehaviour for Crystal {
    fn random_tick(&self, args: RandomTickArgs<'_>) {
        let Some(ore) = state() else {
            return;
        };
        let world = args.world;
        let pos = args.position;
        let id = world.get_block_state_id(pos);
        let Some(direction) = facing(id) else {
            return;
        };
        let base = world.get_block_state(&pos.offset(direction.to_offset()));
        let Some(recipe) = recipe_for(Block::from_state_id(base.id)) else {
            world.set_block_state(pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
            return;
        };
        let Some(stage) = value(id, "stage").and_then(|stage| stage.parse::<u8>().ok()) else {
            return;
        };
        if self.complete {
            if stage < recipe.stages {
                let next = copy_to(properties_for_base(id, base), ore.crystal);
                world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
            }
            return;
        }
        if stage == recipe.stages {
            let next = copy_to(properties_for_base(id, base), ore.complete);
            world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
            return;
        }
        if stage < recipe.stages
            && f64::from(rand::random::<f32>()) < recipe.growth_chance * ore.growth_scalar
        {
            let mut next = id;
            if stage + 1 == recipe.stages {
                next = copy_to(next, ore.complete);
            }
            let next = with(
                properties_for_base(next, base),
                "stage",
                &(stage + 1).to_string(),
            );
            world.set_block_state(pos, next, BlockFlags::NOTIFY_ALL);
        }
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        // The clicked face's opposite, where the base is.
        let direction = args.direction;
        let base = args
            .world
            .get_block_state(&args.position.offset(direction.to_offset()));
        let Some(recipe) = recipe_for(Block::from_state_id(base.id)) else {
            return args.block.default_state.id;
        };
        let name = DIRECTIONS
            .iter()
            .find(|(_, known)| *known == direction)
            .map_or("down", |(name, _)| name);
        let mut placed = with(
            properties_for_base(args.block.default_state.id, base),
            "facing",
            name,
        );
        placed = with(
            placed,
            "waterlogged",
            if args.replacing.water_source() {
                "true"
            } else {
                "false"
            },
        );
        if self.complete {
            placed = with(placed, "stage", &recipe.stages.to_string());
        }
        placed
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let direction = args.direction.or_else(|| facing(args.state.id));
        direction
            .is_some_and(|direction| Self::survives(args.block_accessor, args.position, direction))
    }

    /// `updateShape`: the base's tool properties, or air without a base.
    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let Some(direction) = facing(args.state_id) else {
            return args.state_id;
        };
        if !Self::survives(args.world, args.position, direction) {
            return Block::AIR.default_state.id;
        }
        // shortcut: vanilla schedules a water tick for a waterlogged crystal here.
        let base = args
            .world
            .get_block_state(&args.position.offset(direction.to_offset()));
        properties_for_base(args.state_id, base)
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let direction = facing(args.state.id)?;
        let base = args
            .world
            .get_block_state(&args.position.offset(direction.to_offset()));
        let Some(recipe) = recipe_for(Block::from_state_id(base.id)) else {
            return Some(0);
        };
        let stage: f64 = value(args.state.id, "stage")?.parse().ok()?;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        Some((stage / f64::from(recipe.stages) * 15.0).floor() as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_reads_what_config_lib_writes() {
        let table =
            read_toml("# a\n# b\nenableRecipes = true\n\nspawnChanceScalar = 0.5\nother = 2\n");
        assert_eq!(table.get("enableRecipes"), Some(&Toml::Bool(true)));
        assert_eq!(table.get("spawnChanceScalar"), Some(&Toml::Double(0.5)));
        assert_eq!(table.get("other"), Some(&Toml::Int(2)));
        assert!(read_toml("[table]\nx = 1\n").is_empty());
    }
}
