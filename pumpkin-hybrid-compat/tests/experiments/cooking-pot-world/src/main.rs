mod advancements;
#[path = "../../../../host/src/server/aot_plugins.rs"]
mod aot_plugins;
mod biomes;
mod cable;
#[path = "../../../../host/src/server/clumps.rs"]
mod clumps;
mod clumps_award;
#[path = "../../../../host/src/server/command_blocker.rs"]
mod command_blocker;
mod damage_types;
mod density;
mod dialogs;
mod dimensions;
mod energy;
mod fabric_command;
mod filament_areas;
mod filament_blocks;
mod filament_containers;
mod filament_decorations;
mod filament_entities;
mod filament_items;
mod filament_footprint;
mod generator;
mod jigsaw;
mod jigsaw_structures;
mod material;
mod menu;
mod mining_portals;
mod placed_features;
mod pot_food;
mod pot_loot;
mod predicates;
mod random_item;
mod reborn_payload;
mod registry_tags;
mod serve;
mod structure_sets;
mod structure_tags;
#[path = "../../../../host/src/server/teleport_commands/mod.rs"]
mod teleport_commands;
mod timelines;

use pumpkin_config::{LoadConfiguration, PumpkinConfig};
use pumpkin_core::block::entities::{
    BlockEntity, DynamicBlockEntityRegistration, register_dynamic_block_entities,
};
use pumpkin_core::data::VanillaData;
use pumpkin_core::data::datapack::{
    BuiltinDatapack, DatapackManager,
    recipe_loader::{
        parse_builtin_cooking_recipe, parse_builtin_crafting_recipe,
        parse_builtin_stonecutting_recipe,
    },
};
use pumpkin_core::server::Server;
use pumpkin_core::world::loot::ItemModifier;
use pumpkin_core::world::{BlockFlags, World};
use pumpkin_data::Block;
use pumpkin_data::block_properties::CampfireLikeProperties;
use pumpkin_data::block_registry::{
    BlockDrops, BlockRegistration, PropertyDefinition, PropertyKind, ShapeDefinition,
};
use pumpkin_data::item::Item;
use pumpkin_data::item_registry::ItemRegistration;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_hybrid_compat::{Result, aot, content_host};
use pumpkin_nbt::{NbtCompound, tag::NbtTag};
use pumpkin_util::loot_table::{LootEnchantmentOptions, parser::parse_loot_table_checked};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::generation::structure::template::StructureTemplate;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

const POT_ID: &str = "farmersdelight:cooking_pot";

struct CookingRuntime {
    pot: aot::PreparedCookingPot,
    recipes: aot::CookingRecipes,
    rice_tag: Vec<String>,
    serving_containers: Vec<String>,
}

impl CookingRuntime {
    fn in_tag(&self, tag: &str, id: &str) -> bool {
        match tag {
            "c:crops/rice" => self.rice_tag.iter().any(|rice| rice == id),
            "minecraft:mushrooms" => {
                matches!(id, "minecraft:red_mushroom" | "minecraft:brown_mushroom")
            }
            _ => false,
        }
    }
}

static COOKING: OnceLock<CookingRuntime> = OnceLock::new();

struct FixturePot {
    position: BlockPos,
    nbt: Mutex<NbtCompound>,
    inventory_action: Mutex<()>,
    comparator_dirty: AtomicBool,
    tick_error_reported: AtomicBool,
}

impl BlockEntity for FixturePot {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        Self {
            position,
            nbt: Mutex::new(nbt.clone()),
            inventory_action: Mutex::default(),
            comparator_dirty: AtomicBool::new(true),
            tick_error_reported: AtomicBool::new(false),
        }
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn resource_location(&self) -> &'static str {
        POT_ID
    }

    fn on_use(self: Arc<Self>, player: &pumpkin_core::entity::player::Player) -> bool {
        menu::open(self, player)
    }

    fn chunk_data_nbt(&self) -> Option<NbtCompound> {
        Some(self.nbt.lock().unwrap().clone())
    }

    fn dynamic_comparator_output(&self) -> Option<u8> {
        let slots = menu::comparator_slots(&self.nbt.lock().unwrap());
        let result = COOKING.get()?.pot.comparator_signal(&slots);
        match result {
            Ok(signal) => Some(signal),
            Err(error) => {
                tracing::warn!("Señal de la olla en {}: {error}", self.position);
                Some(0)
            }
        }
    }

    fn is_comparator_dirty(&self) -> bool {
        self.comparator_dirty.load(Ordering::Relaxed)
    }

    fn clear_comparator_dirty(&self) {
        self.comparator_dirty.store(false, Ordering::Relaxed);
    }

    fn collect_item_components(&self, stack: &mut ItemStack) {
        pot_loot::collect(self, stack);
    }

    fn apply_item_components(&self, stack: &ItemStack) {
        pot_loot::apply(self, stack);
    }

    fn on_block_replaced(self: Arc<Self>, world: &Arc<World>, position: &BlockPos) {
        pot_loot::scatter(&self, world, position);
    }

    fn tick(&self, world: &Arc<World>) {
        let source = BlockPos::new(self.position.0.x, self.position.0.y - 1, self.position.0.z);
        let state = world.get_block_state(&source);
        let source_block = Block::from_state_id(state.id);
        let heated = [Block::CAMPFIRE.id, Block::SOUL_CAMPFIRE.id].contains(&source_block.id)
            && CampfireLikeProperties::from_state_id(state.id).lit;
        let runtime = COOKING
            .get()
            .expect("cooking runtime prepared before the world");
        let _action = self.inventory_action.lock().unwrap();
        let update = runtime.pot.tick_nbt(
            &mut self.nbt.lock().unwrap(),
            heated,
            &runtime.recipes,
            |tag, id| runtime.in_tag(tag, id),
            |id| {
                Item::from_registry_key(id).map(|item| aot::PotItem {
                    stack_limit: ItemStack::new(1, item).get_max_stack_size(),
                    remainder: pot_food::container_for(id),
                })
            },
        );
        let update = match update {
            Ok(update) => {
                if self.tick_error_reported.load(Ordering::Relaxed) {
                    self.tick_error_reported.store(false, Ordering::Relaxed);
                }
                update
            }
            Err(error) => {
                if !self.tick_error_reported.swap(true, Ordering::Relaxed) {
                    tracing::warn!("Olla en {}: {error}", self.position);
                }
                return;
            }
        };
        if update.inventory_changed {
            self.comparator_dirty.store(true, Ordering::Relaxed);
        }
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.child_tags
            .extend(self.nbt.lock().unwrap().child_tags.clone());
    }
}

fn register_pot() -> Result<&'static Block> {
    let enum_property = |name: &str, values: &[&str]| PropertyDefinition {
        name: name.into(),
        kind: PropertyKind::Enum(values.iter().map(|value| (*value).into()).collect()),
    };
    Ok(Block::register_dynamic(BlockRegistration {
        key: POT_ID.into(),
        properties: vec![
            enum_property("facing", &["north", "south", "west", "east"]),
            enum_property("support", &["none", "tray", "handle"]),
            PropertyDefinition {
                name: "waterlogged".into(),
                kind: PropertyKind::Bool,
            },
        ],
        default_state: vec![("waterlogged".into(), "false".into())],
        hardness: 1.0,
        blast_resistance: 1.0,
        requires_correct_tool: false,
        sound_type: "stone".into(),
        luminance: 0,
        can_occlude: false,
        replaceable: false,
        map_color: 0,
        collision_shape: ShapeDefinition::Empty,
        selection_shape: ShapeDefinition::FullCube,
        connect_rules: Vec::new(),
        drops: BlockDrops::SelfItem,
        tags: Vec::new(),
    })?)
}

#[test]
fn pot_item_preserves_only_the_unserved_meal_and_its_container() {
    use pumpkin_data::data_component_impl::{
        CookingPotContainerImpl, CookingPotMealImpl, DataComponentImpl,
    };
    use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;

    let pos = BlockPos::new(0, 150, 0);
    let mut nbt = NbtCompound::new();
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            fixture_stack(0, "minecraft:carrot", 3),
            fixture_stack(6, "minecraft:mushroom_stew", 2),
            fixture_stack(8, "minecraft:mushroom_stew", 1),
        ],
    );
    nbt.put_compound("Inventory", inventory);
    let NbtTag::Compound(container) = fixture_stack(7, "minecraft:bowl", 1) else {
        unreachable!()
    };
    nbt.put_compound("Container", container);
    let original = FixturePot::from_nbt(&nbt, pos);
    let restored = FixturePot::from_nbt(&NbtCompound::new(), pos);
    let mut stack = ItemStack::new(1, &Item::POTATO);
    original.collect_item_components(&mut stack);
    let saved = stack.to_nbt().unwrap();
    let components = saved.get_compound("components").unwrap();
    assert_eq!(
        components
            .get_compound("farmersdelight:meal")
            .unwrap()
            .get_int("count"),
        Some(2)
    );
    let stack = ItemStack::read_item_stack(&saved).unwrap();
    assert_eq!(
        stack
            .get_data_component::<CookingPotMealImpl>()
            .unwrap()
            .get_hash(),
        165990497
    );
    assert_eq!(
        stack
            .get_data_component::<CookingPotContainerImpl>()
            .unwrap()
            .get_hash(),
        -1426405511
    );
    let mut bytes = Vec::new();
    ItemStackSerializer::from(stack.clone())
        .write(&mut bytes)
        .unwrap();
    let decoded = ItemStackSerializer::read(&mut std::io::Cursor::new(bytes))
        .unwrap()
        .to_stack();
    assert!(decoded.are_equal(&stack));
    restored.apply_item_components(&decoded);
    let mut nbt = restored.nbt.lock().unwrap();
    assert!(menu::get_slot(&nbt, "Inventory", 0).is_empty());
    assert_eq!(menu::get_slot(&nbt, "Inventory", 6).item_count, 2);
    assert!(menu::get_slot(&nbt, "Inventory", 8).is_empty());
    assert_eq!(
        nbt.get_compound("Container").unwrap().get_string("id"),
        Some("minecraft:bowl")
    );
    nbt.child_tags.remove("Inventory");
    drop(nbt);
    let mut empty = ItemStack::new(1, &Item::POTATO);
    restored.collect_item_components(&mut empty);
    assert!(empty.get_data_component::<CookingPotMealImpl>().is_none());
    assert!(
        empty
            .get_data_component::<CookingPotContainerImpl>()
            .is_none()
    );
}

#[test]
fn pot_item_restores_rice_bowl_when_saved_meal_has_no_container() {
    Item::register_dynamic(ItemRegistration {
        key: "farmersdelight:cooked_rice".to_owned(),
        components: Vec::new(),
        max_stack_size: Some(16),
    })
    .unwrap();
    let pos = BlockPos::new(0, 150, 0);
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![fixture_stack(6, "farmersdelight:cooked_rice", 2)],
    );
    let mut nbt = NbtCompound::new();
    nbt.put_compound("Inventory", inventory);
    let original = FixturePot::from_nbt(&nbt, pos);
    let restored = FixturePot::from_nbt(&NbtCompound::new(), pos);
    let mut stack = ItemStack::new(1, &Item::POTATO);
    original.collect_item_components(&mut stack);
    restored.apply_item_components(&stack);
    let nbt = restored.nbt.lock().unwrap();
    let container = nbt.get_compound("Container").unwrap();
    assert_eq!(container.get_string("id"), Some("minecraft:bowl"));
    assert_eq!(container.get_int("count"), Some(1));
    assert_eq!(menu::get_slot(&nbt, "Inventory", 6).item_count, 2);
}

fn handled_state(block: &Block) -> pumpkin_data::BlockStateId {
    let index = block
        .dynamic_info()
        .unwrap()
        .strict_index_from_props(&[("support", "handle")])
        .unwrap();
    block.states[usize::from(index)].id
}

fn place_pot(world: &Arc<World>, block: &Block, x: i32, heated: bool) -> BlockPos {
    let pos = BlockPos::new(x, 150, 1);
    let heat_source = if heated {
        Block::CAMPFIRE.default_state.id
    } else {
        Block::STONE.default_state.id
    };
    world.set_block_state(
        &BlockPos::new(x, 148, 1),
        Block::STONE.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world.set_block_state(
        &BlockPos::new(x, 149, 1),
        heat_source,
        BlockFlags::NOTIFY_ALL,
    );
    let state = if heated {
        block.default_state.id
    } else {
        handled_state(block)
    };
    world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block_state(&pos).id, state);
    pos
}

fn fixture_stack(slot: i8, id: &str, count: i32) -> NbtTag {
    let mut stack = NbtCompound::new();
    stack.put_byte("Slot", slot);
    stack.put_string("id", id.to_owned());
    stack.put_int("count", count);
    NbtTag::Compound(stack)
}

fn add_pot(world: &Arc<World>, block: &Block, x: i32, heated: bool, elapsed: i32) -> BlockPos {
    let pos = place_pot(world, block, x, heated);
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            fixture_stack(0, "farmersdelight:rice", 2),
            fixture_stack(7, "minecraft:bowl", 2),
        ],
    );
    let mut nbt = NbtCompound::new();
    nbt.put_int("CookTime", elapsed);
    nbt.put_int("CookTimeTotal", 100);
    nbt.put_compound("Inventory", inventory);
    let mut used = NbtCompound::new();
    used.put_int("farmersdelight:cooking/cooked_rice", 4);
    nbt.put_compound("RecipesUsed", used);
    write_fixture_pot(world, pos, nbt);
    pos
}

fn write_fixture_pot(world: &World, pos: BlockPos, mut nbt: NbtCompound) {
    nbt.put_string("id", POT_ID.to_owned());
    let entity = world
        .get_block_entity(&pos)
        .expect("placement creates the registered entity");
    let pot = entity.as_any().downcast_ref::<FixturePot>().unwrap();
    *pot.nbt.lock().unwrap() = nbt;
}

fn read_pot(world: &World, pos: BlockPos) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    world
        .get_block_entity(&pos)
        .unwrap()
        .write_internal(&mut nbt);
    nbt
}

fn register_cooking(jar: &Path) -> Result<DynamicBlockEntityRegistration> {
    let pot = aot::prepare_cooking_pot(jar, Path::new(".aot-cache"))?;
    println!(
        "ELF: {} (cache hit: {})",
        pot.module.display(),
        pot.cache_hit
    );
    let recipes = aot::CookingRecipes::load(jar)?;
    let rice_tag = aot::CookingRecipes::jar_tag(jar, "c:crops/rice")?;
    let serving_containers =
        aot::CookingRecipes::jar_tag(jar, "farmersdelight:serving_containers")?;
    COOKING
        .set(CookingRuntime {
            pot,
            recipes,
            rice_tag,
            serving_containers,
        })
        .map_err(|_| "cooking runtime installed twice")?;

    register_pot()?;
    for (key, stack_limit) in [
        (POT_ID, 1),
        ("farmersdelight:rice", 64),
        ("farmersdelight:cooked_rice", 16),
    ] {
        Item::register_dynamic(ItemRegistration {
            key: key.to_owned(),
            components: Vec::new(),
            max_stack_size: Some(stack_limit),
        })?;
    }
    let block = Block::link_dynamic_item(POT_ID, Item::from_registry_key(POT_ID).unwrap().id)?;
    Ok(DynamicBlockEntityRegistration {
        block,
        id: POT_ID,
        create: |nbt, position| {
            let mut data = nbt.clone();
            data.put_string("id", POT_ID.to_owned());
            Arc::new(FixturePot::from_nbt(&data, position))
        },
    })
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if args
        .next()
        .is_some_and(|flag| flag == content_host::INFO_ARG)
    {
        if args.next().is_some_and(|flag| flag != "--init-settings") || args.next().is_some() {
            return Err("Uso: cooking-pot-world-test --content-host-info".into());
        }
        let minecraft = pumpkin_data::packet::CURRENT_MC_VERSION;
        println!(
            "{}",
            content_host::identity(minecraft, minecraft.protocol_version())
        );
        return Ok(());
    }
    run()
}

#[tokio::main]
async fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let usage = "cooking-pot-world-test <JAR Farmer’s Delight | --no-cooking-pot> [--generator <JAR Tech Reborn>] [--bukkit <JAR Bukkit>]... [--clumps <JAR Clumps>] [--command-blocker <JAR CommandBlocker>] [--teleport-commands <JAR Teleport Commands>] [--randomitem <JAR Forge>] [--mining-dimensions <JAR Fabric>] [--worldgen <JAR Fabric>]... [--fabric-command <JAR Fabric>]... [--reload | --play] [--serve <puerto | IP:puerto>]";
    let pot_jar = args.next().ok_or(usage)?;
    let pot_jar = (pot_jar != "--no-cooking-pot").then(|| PathBuf::from(pot_jar));
    let generator_jar = if args.peek().is_some_and(|arg| arg == "--generator") {
        args.next();
        Some(PathBuf::from(args.next().ok_or(usage)?))
    } else {
        None
    };
    let mut bukkit_jars = Vec::new();
    while args.next_if(|arg| arg == "--bukkit").is_some() {
        bukkit_jars.push(PathBuf::from(args.next().ok_or(usage)?));
    }
    let clumps_jar = if args.peek().is_some_and(|arg| arg == "--clumps") {
        args.next();
        Some(PathBuf::from(args.next().ok_or(usage)?))
    } else {
        None
    };
    let blocker_jar = if args.next_if(|arg| arg == "--command-blocker").is_some() {
        Some(PathBuf::from(args.next().ok_or(usage)?))
    } else {
        None
    };
    let teleport_jar = if args.next_if(|arg| arg == "--teleport-commands").is_some() {
        Some(PathBuf::from(args.next().ok_or(usage)?))
    } else {
        None
    };
    let random_item_jar = if args.next_if(|arg| arg == "--randomitem").is_some() {
        Some(PathBuf::from(args.next().ok_or(usage)?))
    } else {
        None
    };
    let mining_jar = if args.next_if(|arg| arg == "--mining-dimensions").is_some() {
        Some(PathBuf::from(args.next().ok_or(usage)?))
    } else {
        None
    };
    let mut terrain_jars = Vec::new();
    while args.next_if(|arg| arg == "--worldgen").is_some() {
        terrain_jars.push(PathBuf::from(args.next().ok_or(usage)?));
    }
    let mut fabric_commands = Vec::new();
    while args.next_if(|arg| arg == "--fabric-command").is_some() {
        fabric_commands.push(PathBuf::from(args.next().ok_or(usage)?));
    }
    let reload = args.next_if(|arg| arg == "--reload").is_some();
    let play = !reload && args.next_if(|arg| arg == "--play").is_some();
    let listen = match args.next() {
        None => None,
        Some(flag) if flag == "--serve" => {
            let endpoint = args
                .next()
                .and_then(|value| value.into_string().ok())
                .ok_or(usage)?;
            if args.next().is_some() {
                return Err(usage.into());
            }
            Some(serve::Listen::parse(&endpoint, play)?)
        }
        _ => return Err(usage.into()),
    };
    if (!play
        && (pot_jar.is_none()
            || random_item_jar.is_some()
            || mining_jar.is_some()
            || !terrain_jars.is_empty()))
        || listen.is_none()
            && (play
                || !bukkit_jars.is_empty()
                || blocker_jar.is_some()
                || teleport_jar.is_some()
                || !fabric_commands.is_empty())
    {
        return Err(usage.into());
    }
    let mut custom_dimensions = Vec::new();
    let mut standalone_dimension_types = BTreeMap::new();
    let mut dimension_heights = std::collections::BTreeMap::new();
    let mut feature_overrides = Vec::new();
    let mut structure_set_jars = Vec::new();
    let mut structure_jars = Vec::new();
    let mut structure_tag_jars = Vec::new();
    let mut structure_ids = std::collections::BTreeSet::new();
    let mut structure_assets = std::collections::BTreeSet::new();
    let mut advancement_jars = Vec::new();
    let mut biome_tag_jars = Vec::new();
    let mut block_tag_jars = Vec::new();
    let mut item_tag_jars = Vec::new();
    let mut biome_jars = Vec::new();
    let mut carver_jars = Vec::new();
    let mut loot_tables = HashMap::new();
    let mut item_modifiers = HashMap::new();
    let mut predicate_jars = Vec::new();
    let mut recipes = BTreeMap::new();
    let mut time_resources = timelines::TimeResources::default();
    let mut damage_resources = damage_types::DamageResources::default();
    let mut dialog_jars = Vec::new();
    let mut filament_jars = Vec::new();
    let mut filament_entity_jars = Vec::new();
    let mut filament_item_jars = Vec::new();
    let mut filament_models = std::collections::BTreeSet::new();
    let mut structure_templates = HashMap::new();
    let mut processor_jars = Vec::new();
    let mut pool_jars = Vec::new();
    let mut functions = pumpkin_hybrid_compat::worldgen::FunctionPack::default();
    let mut noise = pumpkin_hybrid_compat::worldgen::NoiseRegistry::default();
    for jar in terrain_jars {
        let worldgen = pumpkin_hybrid_compat::worldgen::fabric_worldgen(&jar)
            .map_err(|error| format!("{}: {error}", jar.display()))?
            .ok_or_else(|| format!("{}: el JAR no declara generación admitida", jar.display()))?;
        time_resources.add(
            &jar,
            worldgen.world_clocks,
            worldgen.timelines,
            worldgen.timeline_tags,
        )?;
        damage_resources.add(&jar, worldgen.damage_types, worldgen.damage_type_tags)?;
        if !worldgen.dialogs.is_empty() {
            dialog_jars.push((jar.clone(), worldgen.dialogs));
        }
        if !worldgen.filament_blocks.is_empty() {
            filament_jars.push((jar.clone(), worldgen.filament_blocks));
        }
        if !worldgen.filament_entities.is_empty() {
            filament_entity_jars.push((jar.clone(), worldgen.filament_entities));
        }
        if !worldgen.filament_items.is_empty() {
            filament_item_jars.push((jar.clone(), worldgen.filament_items));
        }
        filament_models.extend(worldgen.filament_models.into_keys());
        if !worldgen.commands.is_empty() {
            fabric_commands.push(jar.clone());
        }
        noise
            .extend(worldgen.noise)
            .map_err(|error| format!("{}: {error}", jar.display()))?;
        functions
            .extend(worldgen.functions)
            .map_err(|error| format!("{}: {error}", jar.display()))?;
        if !worldgen.structures.is_empty()
            || !worldgen.template_pools.is_empty()
            || !worldgen.processor_lists.is_empty()
            || !worldgen.structure_templates.is_empty()
        {
            structure_assets.insert(pumpkin_hybrid_compat::checksum::digest(
                std::fs::File::open(&jar)?,
            )?);
        }
        for (id, bytes) in worldgen.structure_templates {
            StructureTemplate::from_nbt_bytes(&bytes)
                .map_err(|error| format!("{}: structure_template {id}: {error}", jar.display()))?;
            if structure_templates
                .insert(id.clone(), Arc::<[u8]>::from(bytes))
                .is_some()
            {
                return Err(format!("{}: structure_template {id} duplicada", jar.display()).into());
            }
        }
        predicate_jars.push((jar.clone(), worldgen.predicates));
        for (id, definition) in worldgen.item_modifiers {
            let modifier = ItemModifier::compile(definition)
                .map_err(|error| format!("{}: item_modifier {id}: {error}", jar.display()))?;
            if item_modifiers
                .insert(id.clone(), Arc::new(modifier))
                .is_some()
            {
                return Err(format!("{}: item_modifier {id} duplicado", jar.display()).into());
            }
        }
        for (id, definition) in worldgen.loot_tables {
            let table = parse_loot_table_checked(
                &definition,
                &|name| pumpkin_data::loot_table::get_loot_predicate(name).cloned(),
                |options| match options {
                    LootEnchantmentOptions::Tag(tag) => pumpkin_data::tag::get_tag_ids(
                        pumpkin_data::tag::RegistryKey::Enchantment,
                        tag,
                    )
                    .is_some(),
                    LootEnchantmentOptions::Enchantments(names) => names
                        .iter()
                        .all(|name| pumpkin_data::Enchantment::from_name(name).is_some()),
                },
            )
            .ok_or_else(|| {
                format!(
                    "{}: loot_table {id} fuera del contrato de botín",
                    jar.display()
                )
            })?;
            if loot_tables.insert(id.clone(), Arc::new(table)).is_some() {
                return Err(format!("{}: loot_table {id} duplicada", jar.display()).into());
            }
        }
        for (id, definition) in worldgen.recipes {
            if recipes
                .insert(id.clone(), (jar.clone(), definition))
                .is_some()
            {
                return Err(format!("{}: recipe {id} duplicada", jar.display()).into());
            }
        }
        custom_dimensions.extend(worldgen.dimensions);
        for (id, properties) in worldgen.standalone_dimension_types {
            if standalone_dimension_types
                .insert(id.clone(), properties)
                .is_some()
            {
                return Err(format!("{}: dimension_type {id} duplicado", jar.display()).into());
            }
        }
        for (id, height) in worldgen.dimension_heights {
            if dimension_heights.insert(id.clone(), height).is_some() {
                return Err(format!("{}: dimension_type {id} duplicado", jar.display()).into());
            }
        }
        biome_tag_jars.push((jar.clone(), worldgen.biome_tags));
        block_tag_jars.push((jar.clone(), worldgen.block_tags));
        item_tag_jars.push((jar.clone(), worldgen.item_tags));
        biome_jars.push((jar.clone(), worldgen.biomes));
        carver_jars.push((jar.clone(), worldgen.carvers));
        processor_jars.push((jar.clone(), worldgen.processor_lists));
        pool_jars.push((jar.clone(), worldgen.template_pools));
        structure_set_jars.push((jar.clone(), worldgen.structure_sets));
        structure_ids.extend(worldgen.structures.keys().cloned());
        if !worldgen.structure_tags.is_empty() {
            structure_tag_jars.push((jar.clone(), worldgen.structure_tags));
        }
        structure_jars.push((jar.clone(), worldgen.structures));
        advancement_jars.push((jar.clone(), worldgen.advancements));
        feature_overrides.push((jar, worldgen.placed_features, worldgen.configured_features));
    }
    dimensions::link_dimension_types(&mut custom_dimensions, standalone_dimension_types)?;
    let predicates = predicates::compile(predicate_jars)?;
    if !predicates.is_empty() {
        println!("Predicados Fabric: {}", predicates.len());
    }
    if !loot_tables.is_empty() {
        println!("Botín Fabric: {} tablas", loot_tables.len());
    }
    let function_tags = functions.resolve_tags()?;
    if !functions.bodies.is_empty() {
        println!(
            "Funciones Fabric: {} cuerpos, {} etiquetas",
            functions.bodies.len(),
            function_tags.len()
        );
    }
    noise.validate_dimensions(
        custom_dimensions
            .iter()
            .map(|dimension| (dimension.name.as_str(), dimension.noise_settings())),
    )?;
    let mut config = PumpkinConfig::load(&std::env::current_dir()?);
    if !play {
        config.basic.default_level_name = "cooking-pot-test-world".into();
        config.basic.allow_end = false;
        config.basic.allow_nether = false;
    }
    use pumpkin_config::chunk::ChunkConfig;
    if !play || !matches!(config.advanced.world.chunk, ChunkConfig::Anvil(_)) {
        config.advanced.world.chunk = ChunkConfig::Anvil(Default::default());
    }
    let mut entities = Vec::new();
    let block = pot_jar
        .as_deref()
        .map(register_cooking)
        .transpose()?
        .map(|registration| {
            let block = registration.block;
            entities.push(registration);
            block
        });
    let generator = if let Some(jar) = &generator_jar {
        let registration = generator::register(jar)?;
        let block = registration.block;
        entities.push(registration);
        entities.push(energy::register(jar)?);
        entities.push(cable::register(jar)?);
        Some(block)
    } else {
        None
    };
    if let Some(jar) = &pot_jar {
        pot_food::register(jar)?;
    }
    if let Some(jar) = &mining_jar {
        mining_portals::register(jar)?;
    }
    // Filament blocks follow the other registered blocks, which keeps the ids of synced mods.
    let mut filament = filament_blocks::register(filament_jars, &mut entities)?;
    filament.items.extend(filament_items::register(filament_item_jars)?);
    filament_entities::install(filament_entity_jars, &filament_models)?;
    if !filament.items.is_empty() {
        pumpkin_data::client_items::install(filament.items)?;
    }
    Item::freeze_dynamic_registry();
    register_dynamic_block_entities(entities)?;
    registry_tags::install_blocks(block_tag_jars)?;
    registry_tags::install_items(item_tag_jars)?;
    let builtin_recipes = recipes
        .into_iter()
        .map(|(id, (jar, definition))| {
            parse_builtin_crafting_recipe(id.clone(), &definition)
                .or_else(|| parse_builtin_cooking_recipe(id.clone(), &definition))
                .or_else(|| parse_builtin_stonecutting_recipe(id.clone(), &definition))
                .ok_or_else(|| {
                    format!(
                        "{}: recipe {id} tipo de receta o datos fuera del contrato",
                        jar.display()
                    )
                })
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if !builtin_recipes.is_empty() {
        println!("Recetas Fabric: {}", builtin_recipes.len());
    }
    let processor_lists = jigsaw::processors(processor_jars)?;
    let template_pools = jigsaw::pools(pool_jars, &structure_templates, &processor_lists)?;
    let placed_features = placed_features::install(feature_overrides, &structure_templates)?;
    let saved_biomes = biomes::install(biome_jars, carver_jars, &placed_features)?;
    registry_tags::install_biomes(biome_tag_jars)?;
    jigsaw_structures::install(structure_jars, |id| template_pools.contains_key(id))?;
    structure_tags::install(structure_tag_jars, &structure_ids)?;
    let assets: String = structure_assets.into_iter().collect();
    let saved_structure_sets = structure_sets::install(structure_set_jars, &assets)?;
    let saved_noise = density::install(noise)?;
    let (mut time_registries, timeline_tags) = time_resources.compile(&custom_dimensions)?;
    let dialogs = dialogs::compile(dialog_jars)?;
    if !dialogs.is_empty() {
        time_registries.insert("minecraft:dialog".to_owned(), dialogs);
    }
    let (damage_types, damage_type_tags) = damage_resources.compile()?;
    let dimensions = dimensions::load(
        mining_jar.as_deref(),
        custom_dimensions,
        dimension_heights,
        &saved_noise,
    )?;
    for entry in &dimensions.entries {
        use pumpkin_data::dimension::Dimension;
        if entry.dimension.minecraft_name == Dimension::THE_END.minecraft_name
            && !config.basic.allow_end
            || entry.dimension.minecraft_name == Dimension::THE_NETHER.minecraft_name
                && !config.basic.allow_nether
        {
            return Err(format!(
                "{}: la dimensión está desactivada en pumpkin.toml",
                entry.dimension.minecraft_name
            )
            .into());
        }
    }
    advancements::install(advancement_jars)?;
    Block::freeze_dynamic_registry();
    if !filament.states.is_empty() {
        pumpkin_data::client_states::install(filament.states, filament.taken)?;
    }
    let _world_lock = serve::prepare_world(
        &config.basic,
        (!play).then_some(reload),
        &dimensions.entries,
    )?;

    let _ = rustls::crypto::ring::default_provider().install_default();
    pumpkin_core::init_logger(&config.advanced);
    if let Some(listen) = listen {
        serve::stop_on_signal()?;
        return serve::run(
            config,
            (!play).then(|| serve::Demo {
                block: block.expect("the demonstration requires Farmer’s Delight"),
                generator,
                reload,
            }),
            serve::Extensions {
                has_cooking_pot: block.is_some(),
                bukkit: bukkit_jars,
                clumps: clumps_jar,
                blocker: blocker_jar,
                teleport: teleport_jar,
                random_item: random_item_jar,
                fabric_commands,
                dimensions,
                saved_biomes,
                saved_structure_sets,
                datapacks: DatapackManager::with_builtin(BuiltinDatapack {
                    crafting_recipes: builtin_recipes,
                    dynamic_registries: time_registries,
                    timeline_tags,
                    damage_types,
                    damage_type_tags,
                    functions: functions
                        .bodies
                        .into_iter()
                        .map(|(name, commands)| (name, commands.into()))
                        .collect(),
                    function_tags,
                    loot_tables,
                    item_modifiers,
                    predicates,
                    structure_templates,
                    processor_lists,
                    template_pools,
                }),
                generator: generator_jar,
            },
            listen,
        )
        .await;
    }
    let block = block.expect("the world test requires Farmer’s Delight");
    if let Some(jar) = &clumps_jar {
        clumps::install(jar, Path::new(".aot-cache"))?;
    }
    let server = Server::new(
        config.basic,
        config.advanced,
        config.telemetry,
        VanillaData::load(),
        Vec::new(),
    )
    .await?;
    let world = load_test_chunk(&server).await?;
    if reload {
        let hot = BlockPos::new(1, 150, 1);
        let cold = BlockPos::new(3, 150, 1);
        assert_eq!(world.get_block_state(&hot).id, block.default_state.id);
        assert_eq!(world.get_block_state(&cold).id, handled_state(block));
        let served = read_pot(&world, hot);
        let cooled = read_pot(&world, cold);
        let items = served
            .get_compound("Inventory")
            .unwrap()
            .get_list("Items")
            .unwrap();
        assert!(items.iter().any(|tag| {
            let stack = tag.extract_compound().unwrap();
            stack.get_byte("Slot") == Some(8)
                && stack.get_string("id") == Some("farmersdelight:cooked_rice")
        }));
        assert_eq!(
            served
                .get_compound("RecipesUsed")
                .unwrap()
                .get_int("farmersdelight:cooking/cooked_rice"),
            Some(5)
        );
        assert_eq!(cooled.get_int("CookTime"), Some(7));
        if let Some(generator) = generator {
            generator::assert_tick(&world, generator, 1);
            energy::assert_tick(&world, 1);
            generator::assert_battery_tick(&world, 1);
            cable::assert_tick(&world, 1, false);
        }
        server.tick_worlds();
        assert_eq!(read_pot(&world, hot).get_int("CookTime"), Some(1));
        assert_eq!(read_pot(&world, cold).get_int("CookTime"), Some(5));
        if let Some(generator) = generator {
            generator::assert_tick(&world, generator, 2);
            energy::assert_tick(&world, 2);
            generator::assert_battery_tick(&world, 2);
            cable::assert_tick(&world, 2, false);
            server.tick_worlds();
            energy::assert_tick(&world, 3);
            generator::assert_battery_tick(&world, 3);
            cable::assert_tick(&world, 3, false);
            let broken = cable::break_line(&world);
            server.tick_worlds();
            cable::assert_disconnected(&world, broken);
        }
        world.set_block_state(&cold, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        assert!(world.get_block_entity(&cold).is_none());
        println!("WORLD_RELOAD_AND_REPLACEMENT_OK {served}");
        server.shutdown().await;
        return Ok(());
    }
    let hot = add_pot(&world, block, 1, true, 99);
    let cold = add_pot(&world, block, 3, false, 9);
    if let Some(generator) = generator {
        generator::seed(&world, generator);
        generator::seed_batteries(&world, generator);
        energy::seed(&world, generator);
        cable::seed_lines(&world, generator);
        cable::seed_buffers(&world);
    }
    server.tick_worlds();
    if let Some(generator) = generator {
        generator::assert_tick(&world, generator, 1);
        energy::assert_tick(&world, 1);
        generator::assert_battery_tick(&world, 1);
        cable::assert_tick(&world, 1, true);
    }
    let served = read_pot(&world, hot);
    let cooled = read_pot(&world, cold);
    assert_eq!(served.get_string("id"), Some(POT_ID));
    assert_eq!(served.get_int("CookTime"), Some(0));
    assert_eq!(cooled.get_int("CookTime"), Some(7));
    assert_eq!(
        served
            .get_compound("RecipesUsed")
            .unwrap()
            .get_int("farmersdelight:cooking/cooked_rice"),
        Some(5)
    );
    let items = served
        .get_compound("Inventory")
        .unwrap()
        .get_list("Items")
        .unwrap();
    let slots: Vec<_> = items
        .iter()
        .map(|tag| {
            let stack = tag.extract_compound().unwrap();
            (
                stack.get_byte("Slot").unwrap(),
                stack.get_string("id").unwrap(),
                stack.get_int("count").unwrap(),
            )
        })
        .collect();
    assert_eq!(
        slots,
        [
            (0, "farmersdelight:rice", 1),
            (7, "minecraft:bowl", 1),
            (8, "farmersdelight:cooked_rice", 1)
        ]
    );
    println!("WORLD_TICK_COOKING_OK {served}");
    println!("WORLD_TICK_COLD_OK {cooled}");
    if clumps_jar.is_some() {
        clumps_award::run(&world);
    }
    server.shutdown().await;
    Ok(())
}

async fn load_test_chunk(server: &Server) -> Result<Arc<World>> {
    let world = server.worlds.load()[0].clone();
    let chunk = Vector2::new(0, 0);
    world.set_chunk_force_loaded(chunk, true)?;
    world.level.get_or_fetch_chunk(chunk, |_| ()).await;
    Ok(world)
}
