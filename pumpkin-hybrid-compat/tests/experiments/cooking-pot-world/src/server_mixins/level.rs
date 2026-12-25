//! What a mod's creatures ask of the level they are in: its blocks' shapes and fluids, its
//! light and weather, its border and who is near. The rest of a level's queries are the
//! module's, over these (`pumpkin.codecs.Level`).

use super::{Object, add, argument, constant, living, position, world};
use pumpkin_core::{entity::EntityBase, world::World};
use pumpkin_data::{Block, BlockDirection, BlockStateId, fluid::Fluid, game_rules::{GameRule, GameRuleValue}, poi_type::PoiType, structures::StructureKeys};
use pumpkin_hybrid_compat::aot::general_runtime::{array_list, double_array, list_push, object_array, read_array, read_byte_array, read_string, string};
use pumpkin_world::chunk::io::Dirtiable;
use pumpkin_util::{Hand, math::{boundingbox::BoundingBox, position::BlockPos, vector2::Vector2, vector3::Vector3}};
use std::sync::{Arc, PoisonError};

fn double(word: i64) -> f64 {
    f64::from_bits(word as u64)
}

fn bits(value: f64) -> i64 {
    value.to_bits() as i64
}

fn single(value: f32) -> i64 {
    value.to_bits().into()
}

/// The chunk goes to disk with the next save.
pub(super) fn unsaved(world: &World, chunk: Vector2<i32>) {
    world.level.read_chunk_sync(&chunk, |chunk| chunk.mark_dirty(true));
}

/// Six words as a box's corners.
fn bounds(words: &[i64]) -> Option<BoundingBox> {
    let corners: [f64; 6] = std::array::from_fn(|at| words.get(at).copied().map_or(0.0, double));
    let [x1, y1, z1, x2, y2, z2] = corners;
    (words.len() == 6).then(|| BoundingBox { min: Vector3::new(x1, y1, z1), max: Vector3::new(x2, y2, z2) })
}

fn blocks_in(area: &BoundingBox) -> impl Iterator<Item = BlockPos> {
    BlockPos::iterate(BlockPos::floored_v(area.min), BlockPos::floored_v(area.max))
}

/// An entity of the server's, the module's own object when it is one of its.
fn entity_word(world: &World, entity: Arc<dyn EntityBase>) -> i64 {
    match world.get_player_by_uuid(entity.get_entity().entity_uuid) {
        Some(player) => add(Object::Player(player)),
        None => add(Object::Entity(entity)),
    }
}

fn list(words: impl IntoIterator<Item = i64>) -> Option<i64> {
    let made = array_list()?;
    for word in words {
        list_push(made, word)?;
    }
    Some(made)
}

fn structure_id(key: StructureKeys) -> String {
    match key {
        StructureKeys::Dynamic(id) => id.to_owned(),
        _ => format!("minecraft:{}", key.to_name()),
    }
}

fn structure_tagged(key: StructureKeys, tag: &str) -> bool {
    pumpkin_data::tag::get_tag_values(pumpkin_data::tag::RegistryKey::WorldgenStructure, tag)
        .is_some_and(|members| members.iter().any(|member| StructureKeys::from_name(member) == Some(key)))
}

const POI_TYPES: &str = "minecraft:point_of_interest_type";

/// The blocks of some states in the loaded chunks, within a distance of `center`.
// shortcut: looks at the sections' palettes each time (289 chunks for a radius of 128); keep the
// places by chunk if it shows in a profile.
fn blocks_within(world: &World, center: BlockPos, radius: i32, wanted: impl Fn(BlockStateId) -> bool) -> Vec<BlockPos> {
    const SIDE: i32 = 16;
    let found = std::cell::RefCell::new(Vec::new());
    for x in (center.0.x - radius) >> 4..=(center.0.x + radius) >> 4 {
        for z in (center.0.z - radius) >> 4..=(center.0.z + radius) >> 4 {
            world.level.read_chunk_sync(&Vector2::new(x, z), |chunk| {
                let sections = chunk.section.block_sections.read().unwrap_or_else(PoisonError::into_inner);
                for (index, section) in sections.iter().enumerate() {
                    let bottom = chunk.section.min_y + index as i32 * SIDE;
                    if bottom > center.0.y + radius || bottom + SIDE <= center.0.y - radius || !section.contains_matching(&wanted) {
                        continue;
                    }
                    for (y, dz, dx) in (0..SIDE).flat_map(|y| (0..SIDE).flat_map(move |z| (0..SIDE).map(move |x| (y, z, x)))) {
                        if wanted(section.get(dx as usize, y as usize, dz as usize)) {
                            let at = Vector3::new(x * SIDE + dx, bottom + y, z * SIDE + dz);
                            let away = [at.x - center.0.x, at.y - center.0.y, at.z - center.0.z].map(i64::from);
                            if away.iter().map(|side| side * side).sum::<i64>() <= i64::from(radius).pow(2) {
                                found.borrow_mut().push(BlockPos(at));
                            }
                        }
                    }
                }
            });
        }
    }
    found.into_inner()
}

/// `pumpkin.library.HostLevel`, the contract of these.
fn host_level(name: &str, arguments: &[i64]) -> Option<i64> {
    if name == "broadcast" {
        let (packet, bytes) = (read_string(arguments[2])?, read_byte_array(arguments[3])?);
        living::broadcast(arguments[0] as i32, arguments[1] != 0, &packet, &bytes);
        return Some(0);
    }
    if matches!(name, "menuSlot" | "menuData") {
        return super::menus::changed(name, arguments);
    }
    if name == "loot" {
        use pumpkin_core::world::loot;
        let Object::ResourceKey(table) = argument(arguments[0])? else { return None };
        let Some(table) = super::loot::table(&table) else {
            // Vanilla's `LootTable.EMPTY`.
            return list(std::iter::empty());
        };
        let (mut stacks, mut random) =
            super::loot::with_params(arguments[1], |params| loot::roll_loot_from_handle(&table, arguments[3], params));
        if arguments[2] != 0 {
            use pumpkin_data::item_stack::ItemStack;
            let taken = read_byte_array(arguments[2])?;
            let mut slots: Vec<ItemStack> = taken
                .iter()
                .map(|&taken| if taken == 0 { ItemStack::EMPTY.clone() } else { ItemStack::new(1, &pumpkin_data::item::Item::STONE) })
                .collect();
            loot::place_items_in_slots(&mut slots, stacks, &mut random);
            for (slot, _) in slots.iter_mut().zip(&taken).filter(|(_, taken)| **taken != 0) {
                *slot = ItemStack::EMPTY.clone();
            }
            stacks = slots;
        }
        return list(stacks.into_iter().map(|stack| add(Object::Stack(std::rc::Rc::new(std::cell::RefCell::new(stack))))));
    }
    if name == "tag" {
        let (Object::BuiltInRegistry(registry), Object::Tag(_, tag)) = (argument(arguments[0])?, argument(arguments[1])?) else { return None };
        let holders: Vec<Object> = match registry {
            "minecraft:item" => super::items::tag_members(pumpkin_data::tag::RegistryKey::Item, &tag)
                .into_iter()
                .filter_map(pumpkin_data::item::Item::from_id)
                .map(|item| Object::ItemHolder(super::items::item_object(item)))
                .collect(),
            // No data gives these a tag.
            "minecraft:memory_module_type" | "minecraft:activity" => Vec::new(),
            _ => return None,
        };
        return Some(if holders.is_empty() { 0 } else { add(Object::Holders(std::rc::Rc::new(holders))) });
    }
    if name == "placedFeature" {
        return super::features::placed(arguments);
    }
    if name == "building" {
        return super::features::building(arguments);
    }
    if name == "create" {
        let wanted = read_string(arguments[1])?;
        let Some((kind, _)) = super::entities::registered().into_iter().find(|(_, key)| *key == wanted) else { return Some(0) };
        return super::entities::create(kind, arguments[0]);
    }
    if name == "poiTypes" {
        let vanilla = PoiType::ALL.iter().map(|kind| format!("minecraft:{}", kind.name()));
        let mods = super::items::mod_entry_keys().into_iter().filter(|(registry, _)| registry == POI_TYPES);
        return list(vanilla.chain(mods.map(|(_, key)| key)).map(|key| add(Object::PoiHolder(key))));
    }
    let world = match argument(arguments[0])? {
        Object::Chunk(world, ..) => world,
        level => world(Some(level))?,
    };
    Some(match name {
        "structures" => {
            let found = world.level.world_gen().structures_in_chunk(arguments[1] as i32, arguments[2] as i32);
            list(found.into_iter().map(|key| add(Object::Structure(key))))?
        }
        "pois" => {
            let Object::PoiHolder(kind) = argument(arguments[1])? else { return None };
            let center = position(argument(arguments[3]))?;
            let found = match read_array(arguments[2]) {
                Some(states) => {
                    let states: Vec<BlockStateId> = states
                        .into_iter()
                        .filter_map(|state| super::state_id(argument(state)))
                        .collect();
                    blocks_within(&world, center, arguments[4] as i32, |state| states.contains(&state))
                }
                None => {
                    let kind = PoiType::from_name(&kind)?;
                    blocks_within(&world, center, arguments[4] as i32, |state| {
                        u16::try_from(u32::from(state.as_raw())).ok().and_then(PoiType::from_state_id) == Some(kind)
                    })
                }
            };
            list(found.into_iter().map(|at| add(Object::Pos(at.0.x, at.0.y, at.0.z))))?
        }
        "entities" => {
            let except = argument(arguments[1]).and_then(|except| living::base(&except)).map(|except| except.get_entity().entity_id);
            let found = world.get_all_at_box(&bounds(&arguments[2..])?);
            list(
                found
                    .into_iter()
                    .filter(|entity| Some(entity.get_entity().entity_id) != except && !entity.get_entity().is_removed())
                    .map(|entity| entity_word(&world, entity)),
            )?
        }
        "players" => list(world.players.load().iter().map(|player| add(Object::Player(player.clone()))))?,
        "collisions" => {
            let area = bounds(&arguments[2..])?;
            let entity = argument(arguments[1]).and_then(|entity| living::base(&entity));
            let mut corners = Vec::new();
            let mut push = |at: BlockPos, shape: &BoundingBox| {
                corners.extend([at.0.x, at.0.y, at.0.z].map(f64::from));
                corners.extend([shape.min.x, shape.min.y, shape.min.z, shape.max.x, shape.max.y, shape.max.z]);
            };
            if let Some(entity) = entity {
                let (shapes, ends) = world.get_block_collisions(area, entity.as_ref());
                let mut from = 0;
                for (end, at) in ends {
                    for shape in &shapes[from..end] {
                        push(at, shape);
                    }
                    from = end;
                }
            } else {
                // A fence reaches half a block above its own.
                let below = BoundingBox { min: area.min.add_raw(0.0, -0.500_01, 0.0), max: area.max };
                for at in blocks_in(&below) {
                    for shape in world.get_block_state(&at).get_block_collision_shapes_at(&at) {
                        let shape = shape.at_pos(at);
                        if shape.intersects(&area) {
                            push(at, &shape);
                        }
                    }
                }
            }
            double_array(&corners)
        }
        "any" => {
            let area = bounds(&arguments[2..])?;
            i64::from(match arguments[1] {
                0 => blocks_in(&area).any(|at| {
                    let state = world.get_block_state(&at);
                    state.is_suffocating()
                        && state.get_block_collision_shapes_at(&at).any(|shape| shape.at_pos(at).intersects(&area))
                }),
                1 => blocks_in(&area).any(|at| world.get_fluid(&at).id != Fluid::EMPTY.id),
                _ => {
                    let [x1, z1, x2, z2] = [area.min.x, area.min.z, area.max.x, area.max.z].map(|at| at.floor() as i32);
                    !world.has_chunks_at(x1, z1, x2, z2)
                }
            })
        }
        "border" => {
            // One that is not in the world yet meets no border.
            let entity = argument(arguments[1]).and_then(|entity| living::base(&entity));
            let area = bounds(&arguments[2..])?;
            entity.is_some_and(|entity| !world.no_border_collision(entity.as_ref(), area)).into()
        }
        "sound" | "event" => {
            use pumpkin_protocol::java::client::play::{CLevelEvent, CSoundEffect};
            let except: Vec<uuid::Uuid> = match argument(arguments[1]) {
                Some(Object::Player(player)) => vec![player.gameprofile.id],
                _ => Vec::new(),
            };
            if name == "event" {
                let at = position(argument(arguments[3]))?;
                world.broadcast_packet_except(&except, &CLevelEvent::new(arguments[2] as i32, at, arguments[4] as i32, false));
                return Some(0);
            }
            // An event the mod registered without a model of its own is silent.
            let Some(sound) = argument(arguments[2]).and_then(|sound| sound_name(&sound)) else { return Some(0) };
            let source = match argument(arguments[3]) {
                Some(Object::ServerConstant(_, source)) => {
                    pumpkin_data::sound::SoundCategory::from_name(&source.to_ascii_lowercase())
                }
                _ => None,
            };
            let how: Vec<f64> = read_array(arguments[4])?.into_iter().map(double).collect();
            let [x, y, z, volume, pitch] = how[..] else { return None };
            let sound = pumpkin_protocol::IdOr::Value(pumpkin_protocol::SoundEvent { sound_name: sound.into(), range: None });
            let source = source.unwrap_or(pumpkin_data::sound::SoundCategory::Players);
            let (at, seed) = (Vector3::new(x, y, z), rand::random());
            world.broadcast_packet_except(&except, &CSoundEffect::new(sound, source, &at, volume as f32, pitch as f32, seed));
            0
        }
        "difficulty" => world.level_info.load().difficulty as i64,
        "particles" => {
            let at: Vec<f64> = read_array(arguments[3])?.into_iter().map(double).collect();
            let [x, y, z, dx, dy, dz, speed] = at[..] else { return None };
            let offset = Vector3::new(dx as f32, dy as f32, dz as f32);
            let (from, count) = (Vector3::new(x, y, z), arguments[2] as i32);
            match argument(arguments[1]) {
                Some(Object::ServerConstant(_, particle)) => {
                    let Some(particle) = pumpkin_data::particle::Particle::from_name(&particle.to_ascii_lowercase()) else {
                        return Some(0);
                    };
                    world.spawn_particle(from, offset, speed as f32, count, particle);
                }
                Some(Object::BlockParticle(kind, state)) if kind == "BLOCK" => {
                    world.spawn_block_particle(from, offset, speed as f32, count, state);
                }
                // shortcut: other particles with data (dust, a falling block's) are not sent.
                _ => return Some(0),
            }
            world.players.load().len() as i64
        }
        _ => return None,
    })
}

/// A game rule by its 1.21.1 field.
fn game_rule(field: &str) -> Option<GameRule> {
    Some(match field {
        "RULE_DOMOBLOOT" | "MOB_DROPS" => GameRule::MobDrops,
        "RULE_DOENTITYDROPS" | "ENTITY_DROPS" => GameRule::EntityDrops,
        "RULE_DOBLOCKDROPS" | "BLOCK_DROPS" => GameRule::BlockDrops,
        "RULE_MOBGRIEFING" | "MOB_GRIEFING" => GameRule::MobGriefing,
        "RULE_MAX_ENTITY_CRAMMING" | "MAX_ENTITY_CRAMMING" => GameRule::MaxEntityCramming,
        "RULE_SENDCOMMANDFEEDBACK" | "SEND_COMMAND_FEEDBACK" => GameRule::SendCommandFeedback,
        "RULE_SHOWDEATHMESSAGES" | "SHOW_DEATH_MESSAGES" => GameRule::ShowDeathMessages,
        "RULE_UNIVERSAL_ANGER" | "UNIVERSAL_ANGER" => GameRule::UniversalAnger,
        "RULE_FORGIVE_DEAD_PLAYERS" | "FORGIVE_DEAD_PLAYERS" => GameRule::ForgiveDeadPlayers,
        "RULE_PROJECTILESCANBREAKBLOCKS" | "PROJECTILES_CAN_BREAK_BLOCKS" => GameRule::ProjectilesCanBreakBlocks,
        _ => return None,
    })
}

const SOURCE: &str = "net/minecraft/sounds/SoundSource";
/// Vanilla's `SoundSource`, in its order.
const SOURCES: [&str; 10] =
    ["MASTER", "MUSIC", "RECORDS", "WEATHER", "BLOCKS", "HOSTILE", "NEUTRAL", "PLAYERS", "AMBIENT", "VOICE"];
pub(super) const RULES: &str = "net/minecraft/world/level/GameRules";

/// A server's constant of a class without a model, by its field.
/// What an explosion does to the blocks, which is all a mod's block reads of it.
pub(super) const BLOCK_INTERACTION: &str = "net/minecraft/world/level/Explosion$BlockInteraction";

pub(super) fn named(class: &str, field: &str) -> i64 {
    constant(Object::ServerConstant(class.to_owned(), field.to_owned()), |known| {
        matches!(known, Object::ServerConstant(c, n) if c == class && n == field)
    })
}

/// The id of a sound event.
pub(super) fn sound_name(sound: &Object) -> Option<String> {
    match sound {
        Object::Sound(sound) => Some(format!("minecraft:{}", sound.to_name())),
        Object::SoundEvent(id) => Some(id.clone()),
        _ => None,
    }
}

/// `InteractionHand`'s, main hand first.
const HANDS: [(Hand, &str); 2] = [(Hand::Right, "MAIN_HAND"), (Hand::Left, "OFF_HAND")];

/// A hand as the mods compare it: always the same object.
pub(super) fn hand(hand: Hand) -> i64 {
    constant(Object::Hand(hand), |known| matches!(known, Object::Hand(other) if *other == hand))
}

/// A level's own members.
fn level(world: &Arc<World>, name: &str, descriptor: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let at = |index: usize| arguments.get(index).and_then(|&word| position(argument(word)));
    let level = || add(Object::World(world.clone()));
    Some(match name {
        "get.isClientSide" => Some(0),
        "get.random" => Some(add(Object::LevelRandom)),
        // The rules, the border, the teams and the chunks answer as the level, which has them.
        "getPoiManager" | "structureManager" | "getGameRules" | "getWorldBorder" | "getScoreboard" | "getChunkSource" | "getLightEngine" => Some(level()),
        "getDayTime" | "dayTime" => Some(world.get_time_of_day()),
        "getMoonPhase" => Some(world.get_moon_phase() as i64),
        "isRaining" => Some(world.is_raining().into()),
        "isThundering" => Some(world.is_thundering().into()),
        "isRainingAt" => at(0).map(|at| world.is_raining_at(&at).into()),
        "isDay" => Some(world.is_bright_outside().into()),
        "isNight" => Some((!world.dimension.has_fixed_time && world.get_sky_darken() >= 4).into()),
        "getSkyDarken" if arguments.is_empty() => Some(world.get_sky_darken().into()),
        // The engine loads a chunk's entities with it.
        "areEntitiesLoaded" => {
            let (x, z) = ((arguments[0] as i32) << 4, ((arguments[0] >> 32) as i32) << 4);
            Some(world.has_chunks_at(x, z, x, z).into())
        }
        // Vanilla's: under the sea level, the sky over it and nothing but liquid down to there.
        "canSeeSkyFromBelowWater" => at(0).map(|at| {
            let (y, sea) = (at.0.y, world.sea_level);
            let open = |y: i32| {
                let state = world.get_block_state(&BlockPos::new(at.0.x, y, at.0.z));
                state.opacity == 0 || state.is_liquid()
            };
            let top = BlockPos::new(at.0.x, y.max(sea), at.0.z);
            (world.can_see_sky(&top) && (y + 1..sea).all(open)).into()
        }),
        "canSeeSky" => at(0).map(|at| world.can_see_sky(&at).into()),
        "getRawBrightness" => at(0).map(|at| world.get_raw_brightness(&at, arguments[1].clamp(0, 15) as u8).into()),
        "getMaxLocalRawBrightness" if arguments.len() == 1 => {
            at(0).map(|at| world.get_max_local_raw_brightness(&at).into())
        }
        // The features only pass it on.
        "getGenerator" => Some(add(Object::Inert)),
        // None: the nodes are computed from the blocks, as vanilla's are where a level has no cache.
        "getPathTypeCache" => Some(0),
        // The scheduled ticks and the tick rate answer as the level, which has them.
        "getBlockTicks" | "tickRateManager" => Some(level()),
        "tickrate" => Some(single(world.server.upgrade()?.tick_rate_manager.tickrate())),
        "hasScheduledTick" => {
            let block = super::deferred::block_of(&argument(arguments[1])?)?;
            at(0).map(|at| world.is_block_tick_scheduled(&at, block).into())
        }
        "globalLevelEvent" => {
            for level in world.server.upgrade()?.worlds.load().iter() {
                level.broadcast_packet_all(&pumpkin_protocol::java::client::play::CLevelEvent::new(arguments[0] as i32, at(1)?, arguments[2] as i32, true));
            }
            Some(0)
        }
        "getLightEmission" => at(0).map(|at| world.get_block_state(&at).luminance.into()),
        // Vanilla's: how far a block's top is above the position below it, negative infinity for none.
        "getBlockFloorHeight" if arguments.len() == 1 => at(0).map(|at| {
            let top = |at: BlockPos| {
                let state = world.get_block_state(&at);
                let boxes = state.get_block_collision_shapes_at(&at);
                boxes.map(|one| one.max.y).fold(f64::NEG_INFINITY, f64::max)
            };
            let own = top(at);
            let below = if own.is_finite() { own } else { top(at.down()) };
            bits(if own.is_finite() { own } else if below >= 1.0 { below - 1.0 } else { f64::NEG_INFINITY })
        }),
        "getBlockCollisions" => {
            let entity = living::base(&argument(arguments[0])?)?;
            let Some(Object::Aabb([x1, y1, z1, x2, y2, z2])) = argument(arguments[1]) else { return Some(None) };
            let area = BoundingBox::new(Vector3::new(x1, y1, z1), Vector3::new(x2, y2, z2));
            let (found, _) = world.get_block_collisions(area, entity.as_ref());
            let shapes: Option<Vec<i64>> = found
                .iter()
                .map(|one| super::values::shape(&[[one.min.x, one.min.y, one.min.z, one.max.x, one.max.y, one.max.z]]))
                .collect();
            list(shapes?)
        }
        "getMinBuildHeight" => Some(world.dimension.min_y.into()),
        "getMaxBuildHeight" => Some((world.dimension.min_y + world.dimension.height).into()),
        "getBiome" => {
            let at = at(0)?;
            Some(add(Object::BiomeHolder(world.level.get_rough_biome(&at).id)))
        }
        "getEntity" => {
            let found = if descriptor.starts_with("(I)") {
                world.get_entity_by_id(arguments[0] as i32)
            } else {
                living::uuid_of(arguments[0]).and_then(|id| world.get_entity_by_uuid(id))
            };
            Some(found.map_or(0, |entity| entity_word(world, entity)))
        }
        "addFreshEntity" if let Some(Object::Entity(entity)) = argument(arguments[0]) => Some(world.spawn_entity(entity).into()),
        "addFreshEntity" | "addFreshEntityWithPassengers" | "addDuringTeleport" if !matches!(argument(arguments[0]), Some(Object::Orb(..))) => {
            living::join(world, arguments[0]).map(i64::from)
        }
        "gameEvent" => {
            // `(entity, event, where)` or `(event, where, context)`.
            let by_entity = descriptor.starts_with("(Lnet/minecraft/world/entity/");
            let (event, place) = if by_entity { (arguments[1], arguments[2]) } else { (arguments[0], arguments[1]) };
            let place = match argument(place) {
                Some(Object::Vec3(x, y, z)) => Vector3::new(x, y, z),
                Some(Object::Pos(x, y, z)) => BlockPos::new(x, y, z).to_centered_f64(),
                _ => return Some(None),
            };
            if let Some(Object::ServerConstant(_, event)) = argument(event) {
                world.emit_game_event(event.to_ascii_lowercase(), place);
            }
            Some(0)
        }
        // Sent as the tick ends, with what the clients know of its block entity.
        "sendBlockUpdated" => {
            world.block_changed(&at(0)?);
            Some(0)
        }
        "blockEntityChanged" => {
            unsaved(world, at(0)?.chunk_position());
            Some(0)
        }
        "resetEmptyTime" => Some(0),
        "destroyBlock" => {
            let at = at(0)?;
            let flags = if arguments[1] == 0 { super::BlockFlags::SKIP_DROPS } else { super::BlockFlags::empty() };
            Some(world.break_block(&at, None, super::BlockFlags::NOTIFY_ALL | flags).is_some().into())
        }
        "getSharedSpawnPos" => {
            let info = world.level_info.load();
            Some(add(Object::Pos(info.spawn_x, info.spawn_y, info.spawn_z)))
        }
        _ => return None,
    })
}

fn block_state(id: BlockStateId, name: &str, arguments: &[i64]) -> Option<Option<i64>> {
    let state = id.to_state();
    let at = || arguments.get(1).and_then(|&word| position(argument(word)));
    let shape = |boxes: Vec<BoundingBox>| {
        let corners = |one: BoundingBox| [one.min.x, one.min.y, one.min.z, one.max.x, one.max.y, one.max.z];
        add(Object::Shape(boxes.into_iter().map(corners).collect()))
    };
    let blocks = || pumpkin_data::block_properties::blocks_movement(state, id.to_block_id());
    Some(match name {
        "getCollisionShape" => Some(shape(state.get_block_collision_shapes_at(&at()?).collect())),
        // shortcut: a mod's projectile does not ring a bell nor power a target; tell the engine's
        // block when a mod's must.
        "onProjectileHit" => Some(0),
        "getShape" | "getInteractionShape" | "getVisualShape" => Some(shape(state.get_block_outline_shapes_at(&at()?).collect())),
        "getSoundType" => Some(add(Object::SoundType(state.get_sound_type().name))),
        "blocksMotion" => Some(blocks().into()),
        "isSuffocating" => Some(state.is_suffocating().into()),
        "isPathfindable" => {
            let Some(Object::ServerConstant(_, kind)) = argument(arguments[0]) else { return Some(None) };
            Some(i64::from(match kind.as_str() {
                "WATER" => super::fluid_of(id).matches_type(&Fluid::WATER),
                _ => !state.is_full_cube(),
            }))
        }
        "isValidSpawn" => Some((state.is_side_solid(BlockDirection::Up) && state.luminance < 14).into()),
        "entityInside" => {
            let (Some(world), Some(at), Some(entity)) = (world(argument(arguments[0])), at(), argument(arguments[2]).and_then(|entity| living::base(&entity)))
            else {
                return Some(None);
            };
            let server = world.server.upgrade()?;
            server.block_registry.on_entity_collision(id.to_block(), &world, entity.as_ref(), &at, state, &server);
            Some(0)
        }
        _ => return None,
    })
}

pub(super) fn serve((class, name, descriptor): (&str, &str, &str), this: Option<&Object>, arguments: &[i64]) -> Option<Option<i64>> {
    if class == "HostLevel" {
        return Some(host_level(name, arguments));
    }
    match (class, name, this) {
        ("InteractionHand", field, None) if field.starts_with("static.") => {
            Some(HANDS.iter().find(|(_, name)| *name == &field[7..]).map(|(which, _)| hand(*which)))
        }
        ("InteractionHand", "values", None) => {
            Some(Some(object_array(&HANDS.map(|(which, _)| hand(which)))))
        }
        ("InteractionHand" | "Enum" | "Object", "ordinal" | "name" | "toString" | "hashCode", Some(Object::Hand(which))) => {
            let ordinal = HANDS.iter().position(|(known, _)| known == which)?;
            Some(match name {
                "ordinal" | "hashCode" => Some(ordinal as i64),
                _ => Some(string(HANDS[ordinal].1)),
            })
        }
        ("InteractionHand", "instanceof", this) => Some(Some(matches!(this, Some(Object::Hand(_))).into())),
        // The blocks a path may cross are the level's own.
        ("PathNavigationRegion", "<init>", None) => {
            Some(world(argument(arguments[0])).map(|world| add(Object::World(world))))
        }
        ("CampfireBlock", "isLitCampfire", None) => {
            let Some(Object::State(id)) = argument(arguments[0]) else { return Some(None) };
            let id = BlockStateId::from_raw(id)?;
            // Only a lit one gives light.
            Some(Some((id.to_block().name.ends_with("campfire") && id.to_state().luminance > 0).into()))
        }
        ("LightLayer", field, None) if field.starts_with("static.") => {
            Some(Some(named("net/minecraft/world/level/LightLayer", &field[7..])))
        }
        ("LevelLightEngine", "getLayerListener", Some(Object::World(world))) => {
            let Some(Object::ServerConstant(_, layer)) = argument(arguments[0]) else { return Some(None) };
            Some(Some(add(Object::Light(world.clone(), layer == "SKY"))))
        }
        ("LayerLightEventListener", "getLightValue", Some(Object::Light(world, sky))) => {
            let at = position(argument(arguments[0]))?;
            let light = if *sky { world.get_sky_light_level(&at) } else { world.get_block_light_level(&at).unwrap_or(0) };
            Some(Some(light.into()))
        }
        ("BlockParticleOption", "<init>", _) => match (argument(arguments[0])?, argument(arguments[1])?) {
            (Object::ServerConstant(_, kind), Object::State(state)) => Some(Some(add(Object::BlockParticle(kind, state)))),
            _ => Some(None),
        },
        ("Registry", "wrapAsHolder", Some(Object::BuiltInRegistry(_)))
            if matches!(argument(arguments[0]), Some(Object::World(_))) =>
        {
            Some(Some(arguments[0]))
        }
        ("ServerLevel" | "Level", "dimensionTypeRegistration", Some(Object::World(world))) => Some(Some(add(Object::LevelDimension(world.clone())))),
        // A dimension's type has its name.
        ("Holder" | "Holder$Reference", "value" | "unwrapKey" | "is" | "getRegisteredName", Some(Object::LevelDimension(world))) => {
            let key = world.dimension.minecraft_name;
            Some(Some(match (name, arguments.first().and_then(|&word| argument(word))) {
                ("value", _) => add(Object::LevelDimension(world.clone())),
                ("unwrapKey", _) => add(Object::ResourceKey(key.to_owned())),
                ("getRegisteredName", _) => string(key),
                (_, Some(Object::ResourceKey(other) | Object::Identifier(other))) => (other == key).into(),
                _ => 0,
            }))
        }
        ("Holder" | "Holder$Reference", "value" | "unwrapKey" | "is", Some(Object::World(world))) => {
            let key = world.dimension.minecraft_name;
            Some(Some(match (name, arguments.first().and_then(|&word| argument(word))) {
                ("value", _) => add(Object::World(world.clone())),
                ("unwrapKey", _) => add(Object::ResourceKey(key.to_owned())),
                (_, Some(Object::ResourceKey(other) | Object::Identifier(other))) => (other == key).into(),
                // No data pack of the game's own tags a dimension.
                _ => 0,
            }))
        }
        ("EmptyFluid", "instanceof", object) => {
            Some(Some(matches!(object, Some(Object::Fluid(fluid)) if fluid.id == pumpkin_data::fluid::Fluid::EMPTY.id).into()))
        }
        ("CaveVines", "hasGlowBerries", None) => {
            let Some(Object::State(id)) = argument(arguments[0]) else { return Some(None) };
            Some(Some((super::state_property(BlockStateId::from_raw(id)?, "berries").as_deref() == Some("true")).into()))
        }
        // `BiomeAccessor.getClimateSettings`: the biome has them.
        ("BiomeAccessor", "getClimateSettings", Some(Object::Biome(biome))) => Some(Some(add(Object::Biome(*biome)))),
        ("Biome" | "Biome$ClimateSettings", "getBaseTemperature" | "temperature" | "downfall", Some(Object::Biome(biome))) => {
            let (temperature, downfall) = crate::version_content::climate(*biome)?;
            Some(Some(single(if name == "downfall" { downfall } else { temperature })))
        }
        ("Biome", "getPrecipitationAt", Some(Object::Biome(biome))) => {
            let weather = &pumpkin_data::chunk::Biome::from_id(*biome)?.weather;
            let Some(Object::Pos(x, y, z)) = argument(arguments[0]) else { return Some(None) };
            let falls = match (weather.has_precipitation(), weather.is_rain_at(x, y, z, 63)) {
                (false, _) => "NONE",
                (_, true) => "RAIN",
                _ => "SNOW",
            };
            Some(Some(named("net/minecraft/world/level/biome/Biome$Precipitation", falls)))
        }
        // Statics a mod's blocks call through their own superclass.
        (_, "getConnectedDirection", _) if arguments.len() == 1 => {
            let state = super::state_id(argument(arguments[0]))?;
            let side = match super::state_property(state, "face")? {
                "ceiling" => BlockDirection::Down,
                "floor" => BlockDirection::Up,
                _ => match super::state_property(state, "facing")? {
                    "north" => BlockDirection::North,
                    "south" => BlockDirection::South,
                    "west" => BlockDirection::West,
                    _ => BlockDirection::East,
                },
            };
            Some(Some(constant(Object::Direction(side), |known| matches!(known, Object::Direction(other) if *other == side))))
        }
        (_, "canSupportCenter", _) if arguments.len() == 3 => {
            let (Some(world), Some(at), Some(Object::Direction(side))) =
                (world(argument(arguments[0])), position(argument(arguments[1])), argument(arguments[2]))
            else {
                return Some(None);
            };
            Some(Some(pumpkin_core::block::can_support_center(world.as_ref(), &at, side).into()))
        }
        (_, "hasSufficientLight", _) if arguments.len() == 2 => {
            let (Some(world), Some(at)) = (world(argument(arguments[0])), position(argument(arguments[1]))) else { return Some(None) };
            Some(Some((world.get_raw_brightness(&at, 0) >= 8).into()))
        }
        ("MinecraftServer", "getTickCount", Some(Object::Server(server))) => {
            Some(Some(server.tick_count.load(std::sync::atomic::Ordering::Relaxed).into()))
        }
        ("PrintStream", "println", _) => {
            if let Some(text) = arguments.first().and_then(|&word| read_string(word)) {
                println!("{text}");
            }
            Some(Some(0))
        }
        ("MinecraftServer", "getCommands", Some(server)) => Some(Some(add(server.clone()))),
        ("MinecraftServer", "createCommandSourceStack", _) => Some(Some(add(Object::Runner(None)))),
        // Run once the mod's call is over, as the engine queues them.
        ("Commands", "performPrefixedCommand", Some(Object::Server(server))) => {
            let (Some(Object::Runner(player)), Some(command)) = (argument(arguments[0]), read_string(arguments[1])) else {
                return Some(None);
            };
            let source = match player {
                Some(player) => player.get_command_source(server),
                None => pumpkin_core::command::CommandSender::Console.into_source(server),
            };
            server.run_command(source, command.strip_prefix('/').unwrap_or(&command).to_owned());
            Some(Some(0))
        }
        ("Biome", "instanceof", object) => Some(Some(matches!(object, Some(Object::Biome(_))).into())),
        // shortcut: the game's own fluid tags; a tag only a data pack names is left out.
        ("HolderSet" | "HolderSet$Named" | "HolderSet$ListBacked", "size", Some(Object::Holders(all))) => Some(Some(all.len() as i64)),
        ("HolderSet" | "HolderSet$Named" | "HolderSet$ListBacked", "get", Some(Object::Holders(all))) => {
            Some(all.get(arguments[0] as usize).map(|one| add(one.clone())))
        }
        ("HolderSet" | "HolderSet$Named", "instanceof", Some(Object::Holders(_))) => Some(Some(1)),
        ("FluidState", "createLegacyBlock", Some(Object::FluidState(fluid))) => {
            let block = match fluid.name.trim_start_matches("minecraft:") {
                "empty" => pumpkin_data::Block::AIR,
                "lava" | "flowing_lava" => pumpkin_data::Block::LAVA,
                _ => pumpkin_data::Block::WATER,
            };
            Some(Some(super::state(block.default_state.id.as_raw())))
        }
        ("FluidState", "getTags", Some(Object::FluidState(fluid))) => {
            let key = pumpkin_data::tag::RegistryKey::Fluid;
            let tags: Vec<i64> = pumpkin_data::tag::get_latest_map(key)
                .keys()
                .filter(|tag| super::items::tagged(key, fluid.id, tag))
                .map(|tag| add(Object::Tag("minecraft:fluid", (*tag).to_owned())))
                .collect();
            Some(Some(object_array(&tags)))
        }
        // A predicate of one block is the block.
        ("BlockStatePredicate", "forBlock", None) => Some(Some(arguments[0])),
        ("BlockStatePredicate", "test", Some(block)) => {
            let Some(Object::State(id)) = argument(arguments[0]) else { return Some(None) };
            let found = BlockStateId::from_raw(id)?.to_block();
            Some(super::deferred::block_of(block).map(|block| (block.id == found.id).into()))
        }
        // A chunk's blocks are its level's.
        ("LevelChunk" | "ChunkAccess", "getBlockState", Some(Object::Chunk(world, ..))) => {
            Some(position(argument(arguments[0])).map(|at| add(Object::State(world.get_block_state_id(&at).as_raw()))))
        }
        ("LevelChunk" | "ChunkAccess", "getFluidState", Some(Object::Chunk(world, ..))) => {
            Some(position(argument(arguments[0])).map(|at| add(Object::FluidState(world.get_fluid(&at)))))
        }
        ("Structure" | "StructureStart", "instanceof", Some(object)) => Some(Some(matches!(object, Object::Structure(_)).into())),
        ("Registry", "wrapAsHolder", Some(Object::BuiltInRegistry("minecraft:worldgen/structure"))) => Some(Some(arguments[0])),
        ("Holder" | "Holder$Reference" | "StructureStart", _, Some(&Object::Structure(key))) => {
            let id = structure_id(key);
            Some(match name {
                "value" | "getStructure" => Some(add(Object::Structure(key))),
                "isBound" | "isValid" | "instanceof" => Some(1),
                "unwrapKey" | "key" => Some(add(Object::ResourceKey(id))),
                "getRegisteredName" => Some(string(&id)),
                "is" => match argument(arguments[0]) {
                    Some(Object::Tag(_, tag)) => Some(structure_tagged(key, &tag).into()),
                    Some(Object::ResourceKey(other) | Object::Identifier(other)) => Some((other == id).into()),
                    _ => None,
                },
                _ => return None,
            })
        }
        ("Holder" | "Holder$Reference", _, Some(Object::PoiHolder(key))) => Some(match name {
            // No object is made of vanilla's own types.
            "value" => Some(super::items::lookup_mod_entry(POI_TYPES, key).unwrap_or(0)),
            "isBound" | "instanceof" => Some(1),
            "unwrapKey" | "key" => Some(add(Object::ResourceKey(key.clone()))),
            "getRegisteredName" => Some(string(key)),
            "is" => match argument(arguments[0]) {
                Some(Object::Tag(_, tag)) => {
                    // shortcut: only vanilla's types are in a tag; read the jars' when a mod tags its own.
                    let members = pumpkin_data::tag::get_tag_values(pumpkin_data::tag::RegistryKey::PointOfInterestType, &tag);
                    Some(members.is_some_and(|all| all.iter().any(|one| one.trim_start_matches("minecraft:") == key.trim_start_matches("minecraft:"))).into())
                }
                Some(Object::ResourceKey(other) | Object::Identifier(other)) => Some((other == *key).into()),
                _ => None,
            },
            _ => return None,
        }),
        // `pumpkin.codecs.PoiManager` gives a record as its position.
        ("PoiRecord", "getPos", Some(&Object::Pos(x, y, z))) => Some(Some(add(Object::Pos(x, y, z)))),
        ("WorldgenRandom", "seedSlimeChunk", None) => {
            let seed = pumpkin_util::random::seed_slime_chunk(
                arguments[0] as i32,
                arguments[1] as i32,
                arguments[2] as u64,
                arguments[3] as u64,
            );
            Some(Some(add(Object::OwnedRandom(std::rc::Rc::new(std::cell::RefCell::new(
                pumpkin_util::random::RandomGenerator::Legacy(pumpkin_util::random::legacy_rand::LegacyRand::from_seed(seed)),
            ))))))
        }
        // Cobblemon's own name of a level, which its mixin works out from the server's.
        ("ServerLevelDuck", "instanceof", Some(Object::World(_))) => Some(Some(1)),
        ("ServerLevelDuck", "cobblemon$getLevelResourceLocation", Some(Object::World(world))) => {
            Some(Some(add(Object::Identifier(world.dimension.minecraft_name.to_owned()))))
        }
        ("GameEvent", field, None) if field.starts_with("static.") => {
            Some(Some(named("net/minecraft/world/level/gameevent/GameEvent", &field[7..])))
        }
        // The owner of a save before 1.16 by name, or a UUID as text.
        // shortcut: a name gives none; look it up when a world that old is loaded.
        ("OldUsersConverter", "convertMobOwnerIfNecessary", _) => {
            Some(Some(super::read_string(arguments[1]).and_then(|owner| uuid::Uuid::parse_str(&owner).ok()).map_or(0, |owner| super::bodies::uuid(owner).unwrap_or(0))))
        }
        // Vanilla's may be null too: the server keeps no cache of the profiles it saw.
        ("MinecraftServer", "getProfileCache", _) => Some(Some(0)),
        // shortcut: the criteria mods add give no advancement; count them when a mod's advancements load.
        ("SimpleCriterionTrigger", "trigger", _) => Some(Some(0)),
        ("SoundSource", field, None) if field.starts_with("static.") => Some(Some(named(SOURCE, &field[7..]))),
        ("Enum" | "SoundSource", _, Some(Object::ServerConstant(class, source))) if class == SOURCE => Some(match name {
            "instanceof" => Some(1),
            "name" | "toString" => Some(string(source)),
            "getName" => Some(string(&source.to_ascii_lowercase())),
            "ordinal" => SOURCES.iter().position(|known| known == source).map(|at| at as i64),
            _ => return None,
        }),
        ("MinecraftServer", "getLevel", Some(Object::Server(server))) => {
            let Some(Object::ResourceKey(key) | Object::Key(key)) = argument(arguments[0]) else { return None };
            let worlds = server.worlds.load();
            let world = worlds.iter().find(|world| world.dimension.minecraft_name == key);
            Some(Some(world.map_or(0, |world| add(Object::World(world.clone())))))
        }
        // Vanilla's field is the sound's id without its first part: `GENERIC_SPLASH`.

        ("SoundEvents", field, None) if field.starts_with("static.") => {
            let field = field[7..].to_ascii_lowercase();
            let same = |name: &str, first: &str| {
                let rest = name.strip_prefix(first)?;
                (rest.len() == field.len() && rest.bytes().zip(field.bytes()).all(|(a, b)| a == b || (a == b'.' && b == b'_')))
                    .then_some(())
            };
            let id = ["entity.", "", "block.", "item."].iter().find_map(|first| {
                pumpkin_data::sound::Sound::NAMES.iter().find(|name| same(name, first).is_some())
            })?;
            let sound = pumpkin_data::sound::Sound::from_name(id)?;
            Some(Some(constant(Object::Sound(sound), |known| matches!(known, Object::Sound(other) if *other == sound))))
        }
        // A rule whose name the API bridge gives in 26.3's form.
        ("GameRules", field, None) if descriptor.ends_with("GameRules$Key;") && field.strip_prefix("static.").and_then(game_rule).is_some() => {
            Some(Some(named(RULES, &field[7..])))
        }
        ("GameRules", field, None) if field.starts_with("static.RULE_") => Some(Some(named(RULES, &field[7..]))),
        // A rule's value is its key, which `get` reads as `getBoolean` does.
        ("GameRules", "getRule", Some(Object::World(_))) => Some(Some(arguments[0])),
        ("GameRules$BooleanValue" | "GameRules$IntegerValue", "instanceof", Some(Object::ServerConstant(class, _))) if class == RULES => Some(Some(1)),
        ("GameRules$BooleanValue" | "GameRules$IntegerValue", "get", Some(Object::ServerConstant(class, field))) if class == RULES => {
            // shortcut: of whichever world is loaded; the rules are the server's.
            serve(("GameRules", "getInt", descriptor), Some(&Object::World(super::any_world()?)), &[named(RULES, field)])
        }
        ("Explosion", "getBlockInteraction", Some(Object::ServerConstant(class, field))) if class == BLOCK_INTERACTION => Some(Some(named(BLOCK_INTERACTION, field))),
        ("Explosion$BlockInteraction", field, None) if field.starts_with("static.") => Some(Some(named(BLOCK_INTERACTION, &field[7..]))),
        ("GameRules", "getBoolean" | "getInt", Some(Object::World(world))) => {
            let rule = match argument(arguments[0]) {
                Some(Object::ServerConstant(class, field)) if class == RULES && !field.starts_with("mod:") => game_rule(&field)?,
                _ => return Some(super::game_rules::value(arguments[0])),
            };
            let info = world.level_info.load();
            Some(Some(match info.game_rules.get(&rule) {
                GameRuleValue::Bool(value) => i64::from(*value),
                GameRuleValue::Int(value) => *value,
            }))
        }
        ("WorldBorder", _, Some(Object::World(world))) => {
            let border = world.worldborder.lock().unwrap_or_else(PoisonError::into_inner);
            let place = arguments.first().and_then(|&word| argument(word));
            Some(match (name, place) {
                ("isWithinBounds", _) if arguments.len() >= 2 => Some(border.contains(double(arguments[0]), double(arguments[1])).into()),
                ("isWithinBounds", Some(Object::Pos(x, _, z))) => Some(border.contains_block(x, z).into()),
                ("isWithinBounds", Some(Object::Vec3(x, _, z))) => Some(border.contains(x, z).into()),
                ("isWithinBounds", Some(Object::Aabb([x1, y1, z1, x2, y2, z2]))) => {
                    let area = BoundingBox { min: Vector3::new(x1, y1, z1), max: Vector3::new(x2, y2, z2) };
                    Some(border.is_within_bounds_aabb(&area).into())
                }
                ("getMinX" | "getMinZ" | "getMaxX" | "getMaxZ", _) => {
                    let center = if name.ends_with('X') { border.center_x } else { border.center_z };
                    let half = border.new_diameter / 2.0;
                    let edge = if name.starts_with("getMin") { center - half } else { center + half };
                    let limit = f64::from(border.portal_teleport_boundary);
                    Some(bits(edge.clamp(-limit, limit)))
                }
                ("getDistanceToBorder", _) if arguments.len() == 2 => {
                    Some(bits(border.get_distance_to_border(double(arguments[0]), double(arguments[1]))))
                }
                ("getDistanceToBorder", Some(entity)) => {
                    let at = living::base(&entity)?.get_entity().pos.load();
                    Some(bits(border.get_distance_to_border(at.x, at.z)))
                }
                ("isInsideCloseToBorder", Some(entity)) => {
                    let Some(Object::Aabb([x1, y1, z1, x2, y2, z2])) = argument(arguments[1]) else { return Some(None) };
                    let area = BoundingBox { min: Vector3::new(x1, y1, z1), max: Vector3::new(x2, y2, z2) };
                    living::base(&entity).map(|entity| border.is_inside_close_to_border(entity.get_entity(), &area).into())
                }
                ("getDamageSafeZone", _) => Some(bits(border.buffer.into())),
                ("getDamagePerBlock", _) => Some(bits(border.damage_per_block.into())),
                _ => None,
            })
        }
        // shortcut: the server's teams are not told to the mod; look them up when a mod's
        // creature must side with its owner's team.
        ("Scoreboard" | "ServerScoreboard", "getPlayersTeam" | "getPlayerTeam", Some(Object::World(_))) => Some(Some(0)),
        ("ServerLevel" | "Level" | "ServerChunkCache", _, Some(Object::World(world))) => level(world, name, descriptor, arguments),
        ("BlockState" | "BlockBehaviour$BlockStateBase", _, Some(Object::State(id))) => block_state(BlockStateId::from_raw(*id)?, name, arguments),
        ("Block", "getFriction" | "getSpeedFactor" | "getJumpFactor", Some(block)) => {
            let block = super::deferred::block_of(block)?;
            Some(Some(single(match name {
                "getFriction" => block.slipperiness,
                "getSpeedFactor" => block.velocity_multiplier,
                _ => block.jump_velocity_multiplier,
            })))
        }
        // What a mob's path asks: whether a hand opens it, as every door but the iron one.
        ("DoorBlock", "type", Some(block)) => {
            let hand = super::deferred::block_of(block)?.id != Block::IRON_DOOR.id;
            let kind = if hand { "OAK" } else { "IRON" };
            Some(Some(add(Object::ServerConstant("net/minecraft/world/level/block/state/properties/BlockSetType".to_owned(), kind.to_owned()))))
        }
        ("BlockSetType", "canOpenByHand", Some(Object::ServerConstant(_, kind))) => Some(Some((kind != "IRON").into())),
        ("SoundType", _, Some(Object::SoundType(kind))) => {
            let kind = pumpkin_data::block_properties::SOUND_TYPES.iter().find(|known| known.name == *kind)?;
            let sound = match name {
                "getVolume" => return Some(Some(single(kind.volume))),
                "getPitch" => return Some(Some(single(kind.pitch))),
                "getBreakSound" => kind.break_sound,
                "getStepSound" => kind.step_sound,
                "getPlaceSound" => kind.place_sound,
                "getHitSound" => kind.hit_sound,
                "getFallSound" => kind.fall_sound,
                _ => return None,
            };
            Some(Some(add(Object::SoundEvent(format!("minecraft:{}", sound.to_name())))))
        }
        ("FluidState", "isSource", Some(Object::FluidState(fluid))) => {
            Some(Some((fluid.id == Fluid::WATER.id || fluid.id == Fluid::LAVA.id).into()))
        }
        ("FluidState", "getHeight" | "getFlow" | "getShape", Some(Object::FluidState(fluid))) => {
            let (Some(world), Some(at)) = (world(argument(arguments[0])), position(argument(arguments[1]))) else {
                return Some(None);
            };
            let (_, state) = world.get_fluid_and_fluid_state(&at);
            Some(Some(if name == "getHeight" {
                single(world.get_fluid_height(&at, fluid, &state))
            } else if name == "getShape" {
                return Some(super::values::shape(&[[0.0, 0.0, 0.0, 1.0, world.get_fluid_height(&at, fluid, &state).into(), 1.0]]));
            } else {
                let flow = world.get_fluid_velocity(at, fluid, &state);
                add(Object::Vec3(flow.x, flow.y, flow.z))
            }))
        }
        // How far a category's creatures go from the players before they vanish.
        ("MobCategory", "getDespawnDistance" | "getNoDespawnDistance", Some(Object::ServerConstant(_, category))) => {
            Some(Some(match (name, category.as_str()) {
                ("getNoDespawnDistance", _) => 32,
                (_, "WATER_AMBIENT") => 64,
                _ => 128,
            }))
        }
        ("ParticleTypes", field, None) if field.starts_with("static.") => {
            Some(Some(named("net/minecraft/core/particles/ParticleTypes", &field[7..])))
        }
        _ => None,
    }
}
