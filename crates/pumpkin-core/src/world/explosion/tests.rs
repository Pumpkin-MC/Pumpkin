use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use super::{
    BlockInteraction, Explosion, ExplosionDamageCalculator, SimpleExplosionDamageCalculator,
    add_or_append_stack,
};
use crate::block::entities::creaking_heart::CreakingHeartBlockEntity;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, fluid::Fluid, particle::Particle, sound::Sound, tag};
use pumpkin_data::{
    BlockDirection,
    block_properties::{BedPart, CreakingHeartLikeProperties, WhiteBedLikeProperties},
    dimension::Dimension,
    entity::EntityType,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

use crate::{
    block::BlockHitResult,
    entity::{Entity, EntityBase, ai::test_support, mob::creaking::CreakingEntity},
    plugin::{
        BoxFuture, EventRwHandler,
        api::events::{
            EventPriority,
            block::{block_drop_item::BlockDropItemEvent, block_ignite::BlockIgniteEvent},
            world::generic_game::GenericGameEvent,
        },
    },
    server::Server,
};

struct ReplantHeart(BlockPos);

impl EventRwHandler<GenericGameEvent> for ReplantHeart {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.event_key == "entity_die" {
                let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
                let mut props = CreakingHeartLikeProperties::from_state_id(
                    Block::CREAKING_HEART.default_state.id,
                );
                props.natural = !props.natural;
                world.set_block_state(
                    &self.0,
                    props.to_state_id(&Block::CREAKING_HEART),
                    BlockFlags::NOTIFY_ALL,
                );
            }
        })
    }
}

impl EventRwHandler<BlockDropItemEvent> for ReplantHeart {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockDropItemEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.block_pos == self.0 {
                event.world.set_block_state(
                    &self.0,
                    Block::CREAKING_HEART.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destructive_explosion_preserves_creaking_hearts_replanted_by_listeners()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let position = BlockPos::new(8, 64, 8);
    let chunk_pos = position.chunk_position();
    world
        .level
        .loaded_chunks
        .insert(chunk_pos, ChunkData::empty_sync(chunk_pos.x, chunk_pos.y));
    let heart_state = Block::CREAKING_HEART.default_state.id;
    world.set_block_state(&position, heart_state, BlockFlags::NOTIFY_ALL);
    let block_entity = world.get_block_entity(&position).ok_or("missing heart")?;
    let heart = block_entity
        .as_any()
        .downcast_ref::<CreakingHeartBlockEntity>()
        .ok_or("wrong heart type")?;
    let protector = CreakingEntity::new(Entity::new(
        world.clone(),
        Vector3::new(11.5, 64.0, 8.5),
        &EntityType::CREAKING,
    ));
    protector.set_transient(position);
    assert!(world.spawn_entity(protector.clone()));
    assert!(heart.try_adopt_legacy_protector(&world, &protector));
    assert!(heart.is_protector(protector.get_entity().entity_uuid));
    assert!(!protector.is_tearing_down());

    let explode = |interaction| {
        Explosion::new(6.0, position.to_centered_f64(), interaction)
            .with_damage_calculator(Arc::new(SimpleExplosionDamageCalculator::new(
                true, false, None, None,
            )))
            .explode(&world)
    };
    assert!(explode(BlockInteraction::TriggerBlock) > 0);
    assert_eq!(world.get_block_state_id(&position), heart_state);
    assert!(!protector.is_tearing_down());

    let listener = Arc::new(ReplantHeart(position));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(listener.clone(), EventPriority::Normal, None);
    assert!(explode(BlockInteraction::Destroy) > 0);
    assert!(protector.is_tearing_down());
    assert!(!protector.get_entity().is_removed());
    let next = world
        .get_block_entity(&position)
        .ok_or("missing death replacement")?;
    assert!(!Arc::ptr_eq(&block_entity, &next));
    assert_ne!(world.get_block_state_id(&position), heart_state);

    server
        .plugin_manager
        .register_blocking::<BlockDropItemEvent, _>(listener, EventPriority::Normal, None);
    assert!(explode(BlockInteraction::Destroy) > 0);
    assert_eq!(world.get_block_state_id(&position), heart_state);
    let last = world
        .get_block_entity(&position)
        .ok_or("missing loot replacement")?;
    assert!(!Arc::ptr_eq(&next, &last));
    world.level.shutdown().await;
    Ok(())
}

#[test]
fn tnt_minecart_rail_protection_covers_every_rail_type() {
    for rail in [
        &Block::RAIL,
        &Block::POWERED_RAIL,
        &Block::DETECTOR_RAIL,
        &Block::ACTIVATOR_RAIL,
    ] {
        assert!(Explosion::is_rail(rail));
    }
    assert!(!Explosion::is_rail(&Block::STONE));
}

#[test]
fn explosion_drops_merge_into_piles_of_16() {
    let mut drops = Vec::new();
    for x in 0..20 {
        add_or_append_stack(
            &mut drops,
            ItemStack::new(1, &Item::COBBLESTONE),
            BlockPos::new(x, 0, 0),
        );
    }
    add_or_append_stack(
        &mut drops,
        ItemStack::new(1, &Item::DIRT),
        BlockPos::new(0, 1, 0),
    );

    let counts: Vec<_> = drops
        .iter()
        .map(|(pos, stack)| (pos.0.x, stack.item.id, stack.item_count))
        .collect();
    assert_eq!(
        counts,
        [
            (0, Item::COBBLESTONE.id, 16),
            (16, Item::COBBLESTONE.id, 4),
            (0, Item::DIRT.id, 1),
        ]
    );
}

/// A multi-item stack tops up a pile to 16, the rest becomes one pile of any size.
#[test]
fn multi_item_drop_tops_up_then_stays_one_pile() {
    let mut drops = vec![(
        BlockPos::new(0, 0, 0),
        ItemStack::new(10, &Item::COBBLESTONE),
    )];

    add_or_append_stack(
        &mut drops,
        ItemStack::new(32, &Item::COBBLESTONE),
        BlockPos::new(1, 0, 0),
    );

    let counts: Vec<_> = drops.iter().map(|(_, stack)| stack.item_count).collect();
    assert_eq!(counts, [16, 26]);
}

/// Vanilla `areMergable` checks the whole incoming count: 10 + 60 > 64 skips a pile with room for 6.
#[test]
fn pile_with_room_is_skipped_when_both_exceed_the_max_stack() {
    let mut drops = vec![(
        BlockPos::new(0, 0, 0),
        ItemStack::new(10, &Item::COBBLESTONE),
    )];

    add_or_append_stack(
        &mut drops,
        ItemStack::new(60, &Item::COBBLESTONE),
        BlockPos::new(1, 0, 0),
    );

    let counts: Vec<_> = drops.iter().map(|(_, stack)| stack.item_count).collect();
    assert_eq!(counts, [10, 60]);
}

/// The pre-cache ray march, one block read per 0.3 step, kept as the reference.
fn stepwise_positions(
    explosion: &Explosion<'_>,
    world: &crate::world::World,
    mut ray_roll: impl FnMut() -> f32,
) -> rustc_hash::FxHashSet<BlockPos> {
    use pumpkin_data::BlockState;
    let mut positions = rustc_hash::FxHashSet::default();
    let calc = super::DefaultExplosionDamageCalculator;
    for x in 0..16 {
        for y in 0..16 {
            for z in 0..16 {
                if x > 0 && x < 15 && y > 0 && y < 15 && z > 0 && z < 15 {
                    continue;
                }
                let mut dir_x = f64::from(x) / 7.5 - 1.0;
                let mut dir_y = f64::from(y) / 7.5 - 1.0;
                let mut dir_z = f64::from(z) / 7.5 - 1.0;
                let length = (dir_x * dir_x + dir_y * dir_y + dir_z * dir_z).sqrt();
                dir_x /= length;
                dir_y /= length;
                dir_z /= length;
                let (mut pos_x, mut pos_y, mut pos_z) =
                    (explosion.pos.x, explosion.pos.y, explosion.pos.z);
                let mut h = explosion.power * ray_roll().mul_add(0.6, 0.7);
                while h > 0.0 {
                    let block_pos = BlockPos::floored(pos_x, pos_y, pos_z);
                    if !world.is_in_build_limit(block_pos) {
                        break;
                    }
                    let state_id = world.get_block_state_id(&block_pos);
                    let (block, state) = BlockState::from_id_with_block(state_id);
                    let (_fluid, fluid_state) = Fluid::fluid_state_of(state_id);
                    if !state.is_air() || !fluid_state.is_empty {
                        let protects_rail = explosion.protects_rail(world, &block_pos, block);
                        let resistance = if protects_rail {
                            Some(0.0)
                        } else {
                            calc.get_block_explosion_resistance(
                                explosion,
                                world,
                                &block_pos,
                                block,
                                &fluid_state,
                            )
                        };
                        if let Some(resistance) = resistance {
                            h -= (resistance + 0.3) * 0.3;
                        }
                        if h > 0.0
                            && !protects_rail
                            && calc.should_block_explode(explosion, world, &block_pos, block, h)
                        {
                            positions.insert(block_pos);
                        }
                    }
                    pos_x += dir_x * 0.3;
                    pos_y += dir_y * 0.3;
                    pos_z += dir_z * 0.3;
                    h -= 0.225_000_01;
                }
            }
        }
    }
    positions
}

/// Reading each block once per ray, not once per step, explodes exactly the same blocks.
#[tokio::test]
async fn cached_ray_march_matches_the_stepwise_march() -> Result<(), Box<dyn std::error::Error>> {
    use crate::world::BlockFlags;
    use pumpkin_util::math::vector2::Vector2;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    for cx in -2..=1 {
        for cz in -2..=1 {
            world.level.loaded_chunks.insert(
                Vector2::new(cx, cz),
                pumpkin_world::chunk::ChunkData::empty_sync(cx, cz),
            );
        }
    }
    // A deterministic mix of air, weak, strong and fluid blocks, rails included.
    let palette = [
        Block::AIR.default_state.id,
        Block::AIR.default_state.id,
        Block::AIR.default_state.id,
        Block::STONE.default_state.id,
        Block::OAK_PLANKS.default_state.id,
        Block::GLASS.default_state.id,
        Block::OBSIDIAN.default_state.id,
        Block::WATER.default_state.id,
        Block::TNT.default_state.id,
        Block::RAIL.default_state.id,
        Block::DIRT.default_state.id,
    ];
    let mut seed = 7u64;
    let mut next = move || {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as u32
    };
    for x in -9..9 {
        for y in 56..74 {
            for z in -9..9 {
                let state = palette[next() as usize % palette.len()];
                world.set_block_state(&BlockPos::new(x, y, z), state, BlockFlags::FORCE_STATE);
            }
        }
    }

    for (power, rails) in [(4.0, false), (4.0, true), (2.0, false), (6.0, false)] {
        let center = Vector3::new(0.37, 64.81, -0.52);
        let mut explosion = Explosion::new(power, center, BlockInteraction::Destroy);
        if rails {
            explosion = explosion.preserving_rails();
        }
        let rolls: Vec<f32> = (0..1352).map(|_| (next() % 1000) as f32 / 1000.0).collect();
        let mut cached_rolls = rolls.iter().copied();
        let mut stepwise_rolls = rolls.iter().copied();
        let chunks = super::ExplosionChunks::around(&world, center, f64::from(power) * 2.0 + 2.0);
        let cached =
            explosion.exploded_positions(&world, &chunks, || cached_rolls.next().unwrap_or(0.5));
        let stepwise =
            stepwise_positions(&explosion, &world, || stepwise_rolls.next().unwrap_or(0.5));
        assert!(!stepwise.is_empty());
        assert_eq!(cached, stepwise, "power {power}, rails {rails}");

        // Exposure through the cached chunks sees what a clip through the world sees.
        for _ in 0..40 {
            let at = Vector3::new(
                f64::from(next() % 1400) / 100.0 - 7.0,
                f64::from(next() % 1400) / 100.0 + 57.0,
                f64::from(next() % 1400) / 100.0 - 7.0,
            );
            let body = crate::entity::Entity::new(
                world.clone(),
                at,
                &pumpkin_data::entity::EntityType::ZOMBIE,
            );
            chunks.next_pass();
            let through_cache = Explosion::calculate_exposure(&center, &body, &chunks);
            let through_world = Explosion::calculate_exposure(&center, &body, world.as_ref());
            assert_eq!(
                through_cache.to_bits(),
                through_world.to_bits(),
                "at {at:?}"
            );
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn only_a_destructive_explosion_releases_a_silverfish()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::BlockFlags;
    use pumpkin_data::entity::EntityType;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    world.set_block_state(
        &pos,
        Block::INFESTED_STONE.default_state.id,
        BlockFlags::FORCE_STATE,
    );

    let center = pos.to_centered_f64();
    Explosion::new(2.0, center, BlockInteraction::TriggerBlock).explode(&world);
    assert_eq!(world.get_block(&pos), &Block::INFESTED_STONE);
    assert!(world.entities.load().is_empty());

    Explosion::new(2.0, center, BlockInteraction::DestroyWithDecay).explode(&world);
    assert_eq!(world.get_block(&pos), &Block::AIR);
    let entities = world.entities.load_full();
    assert_eq!(entities.len(), 1);
    let silverfish = &entities[0];
    assert_eq!(silverfish.get_entity().entity_type, &EntityType::SILVERFISH);
    assert!(
        silverfish
            .get_mob()
            .is_some_and(|mob| mob.get_mob_entity().living_entity.is_alive())
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn only_an_explosion_with_fire_lights_the_floor() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let center = BlockPos::new(8, 65, 8);
    world
        .level
        .loaded_chunks
        .insert(center.chunk_position(), ChunkData::empty_sync(0, 0));
    let columns = || (0..16).flat_map(|x| (0..16).map(move |z| (x, z)));
    // Obsidian survives, so every position that can catch fire was air all along.
    for (x, z) in columns() {
        world.set_block_state(
            &BlockPos::new(x, 64, z),
            Block::OBSIDIAN.default_state.id,
            BlockFlags::FORCE_STATE,
        );
    }
    let fire_heights = || -> Vec<i32> {
        columns()
            .flat_map(|(x, z)| (56..76).map(move |y| BlockPos::new(x, y, z)))
            .filter(|pos| world.get_block(pos) == &Block::FIRE)
            .map(|pos| pos.0.y)
            .collect()
    };
    let explosion = || Explosion::new(5.0, center.to_centered_f64(), BlockInteraction::Destroy);

    explosion().explode(&world);
    assert!(fire_heights().is_empty());

    // More than 100 floor positions roll 1 in 3 each, so at least one always lights.
    explosion().with_fire().explode(&world);
    let heights = fire_heights();
    assert!(!heights.is_empty());
    assert!(heights.iter().all(|y| *y == 65), "{heights:?}");

    world.level.shutdown().await;
    Ok(())
}

struct CancelIgnition(AtomicUsize);

impl EventRwHandler<BlockIgniteEvent> for CancelIgnition {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockIgniteEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            event.cancelled = true;
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_ignition_leaves_a_crater_without_fire() -> Result<(), Box<dyn std::error::Error>>
{
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let center = BlockPos::new(8, 65, 8);
    world
        .level
        .loaded_chunks
        .insert(center.chunk_position(), ChunkData::empty_sync(0, 0));
    let count = |block: &Block| {
        (0..16)
            .flat_map(|x| (56..76).flat_map(move |y| (0..16).map(move |z| (x, y, z))))
            .filter(|&(x, y, z)| world.get_block(&BlockPos::new(x, y, z)) == block)
            .count()
    };
    for x in 0..16 {
        for y in 60..65 {
            for z in 0..16 {
                world.set_block_state(
                    &BlockPos::new(x, y, z),
                    Block::STONE.default_state.id,
                    BlockFlags::FORCE_STATE,
                );
            }
        }
    }
    let stone = count(&Block::STONE);
    let handler = Arc::new(CancelIgnition(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<BlockIgniteEvent, _>(handler.clone(), EventPriority::Normal, None);

    Explosion::new(5.0, center.to_centered_f64(), BlockInteraction::Destroy)
        .with_fire()
        .explode(&world);

    assert!(count(&Block::STONE) < stone);
    assert_eq!(count(&Block::FIRE), 0);
    assert!(handler.0.load(Ordering::Relaxed) > 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exploding_bed_tells_clients_that_both_halves_are_gone()
-> Result<(), Box<dyn std::error::Error>> {
    let (server_folder, nether_folder) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let server = test_support::server(&server_folder).await?;
    let overworld = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &overworld, "Clicker")?;
    let nether = test_support::world_in_dimension(&nether_folder, Dimension::THE_NETHER);
    let bed = &Block::RED_BED;
    let mut props = WhiteBedLikeProperties::default(bed);
    let foot = BlockPos::new(8, 65, 8);
    let head = foot.offset(props.facing.to_offset());
    nether
        .level
        .loaded_chunks
        .insert(foot.chunk_position(), ChunkData::empty_sync(0, 0));

    for clicked in [foot, head] {
        // Nothing is below the bed, so no fire can replace a half and send its own update.
        for (pos, part) in [(foot, BedPart::Foot), (head, BedPart::Head)] {
            props.part = part;
            nether.set_block_state(
                &pos,
                props.to_state_id(bed),
                BlockFlags::FORCE_STATE
                    | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
                    | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
        }
        nether.flush_block_updates();

        nether.block_registry.on_use(
            bed,
            &player,
            &clicked,
            &BlockHitResult {
                face: &BlockDirection::Up,
                cursor_pos: &Vector3::new(0.5, 0.5, 0.5),
            },
            &server,
            &nether,
        );

        let updates = nether
            .unsent_block_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for half in [foot, head] {
            assert!(nether.get_block_state(&half).is_air());
            assert_eq!(
                updates.get(&half),
                Some(&Block::AIR.default_state.id),
                "clicked {clicked:?}, no update for {half:?}"
            );
        }
        assert!(nether.entities.load().is_empty(), "the bed dropped");
    }
    nether.level.shutdown().await;
    overworld.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn wind_burst_explosion_uses_large_gust_particle_and_immune_block_resistance()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let explosion = Explosion::new(
        3.5,
        Vector3::new(0.0, 64.0, 0.0),
        BlockInteraction::TriggerBlock,
    )
    .with_particles_and_sound(
        Particle::GustEmitterSmall,
        Particle::GustEmitterLarge,
        Sound::EntityWindChargeWindBurst,
    );
    assert!(!explosion.is_small());
    assert_eq!(explosion.particle(), Particle::GustEmitterLarge);
    assert_eq!(explosion.sound(), Sound::EntityWindChargeWindBurst);

    let calc = SimpleExplosionDamageCalculator::new(
        true,
        false,
        Some(1.2),
        Some(&tag::Block::MINECRAFT_BLOCKS_WIND_CHARGE_EXPLOSIONS),
    );
    let pos = BlockPos::new(0, 64, 0);
    let empty_fluid = &Fluid::EMPTY.states[0];
    assert_eq!(
        calc.get_block_explosion_resistance(&explosion, &world, &pos, &Block::BEDROCK, empty_fluid),
        Some(3_600_000.0)
    );
    assert_eq!(
        calc.get_block_explosion_resistance(&explosion, &world, &pos, &Block::LEVER, empty_fluid),
        None
    );
    assert!(calc.should_block_explode(&explosion, &world, &pos, &Block::LEVER, 1.0));

    world.level.shutdown().await;
    Ok(())
}
