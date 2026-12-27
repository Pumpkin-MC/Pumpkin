use std::sync::{Arc, PoisonError, atomic::Ordering};

use pumpkin_data::block_properties::DecoratedPotLikeProperties;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::particle::Particle;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_inventory::Inventory;
use pumpkin_macros::pumpkin_block;
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

use crate::block::entities::{BlockEntity, decorated_pot::DecoratedPotBlockEntity};
use crate::block::placement::PlacementSource;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetComparatorOutputArgs, GetStateForNeighborUpdateArgs, NormalUseArgs,
    OnPlaceArgs, OnProjectileHitArgs, OnStateReplacedArgs, OnSyncedBlockEventArgs,
    PathComputationType, UseWithItemArgs,
};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::projectile::{may_break, may_interact};
use crate::world::World;
use crate::world::game_event::GameEventContext;

const EVENT_POT_WOBBLES: u8 = 1;
const WOBBLE_POSITIVE: u8 = 0;
const WOBBLE_NEGATIVE: u8 = 1;

#[pumpkin_block("minecraft:decorated_pot")]
pub struct DecoratedPotBlock;

enum PotInsertion {
    Inserted(f32),
    Fallback,
    Stale,
}

#[derive(Clone, Copy)]
pub(crate) enum PotSource<'a> {
    Hand(&'a PlacementSource),
    Supplied(Option<&'a PlacementSource>),
}

impl DecoratedPotBlock {
    pub(crate) fn use_on_pot(
        args: &mut UseWithItemArgs<'_>,
        block_entity: &Arc<dyn BlockEntity>,
        source: PotSource<'_>,
    ) -> Option<BlockActionResult> {
        let used_item_id = i32::from(args.item_stack.item.id);
        let pitch_bend = match Self::insert_item(args, block_entity, source) {
            PotInsertion::Inserted(pitch) => pitch,
            PotInsertion::Fallback => return Some(BlockActionResult::PassToDefaultBlockAction),
            PotInsertion::Stale => return None,
        };
        args.world.add_synced_block_event(
            *args.position,
            args.block,
            EVENT_POT_WOBBLES,
            WOBBLE_POSITIVE,
        );
        // Stat listeners can read the pot, so release the slot lock first.
        args.player
            .increment_stat(StatisticCategory::Used, used_item_id, 1);
        args.world.play_sound_fine(
            Sound::BlockDecoratedPotInsert,
            SoundCategory::Blocks,
            &args.position.to_centered_f64(),
            1.0,
            0.7 + 0.5 * pitch_bend,
        );
        args.world.spawn_particle(
            Vector3::new(
                f64::from(args.position.0.x) + 0.5,
                f64::from(args.position.0.y) + 1.2,
                f64::from(args.position.0.z) + 0.5,
            ),
            Vector3::new(0.0, 0.0, 0.0),
            0.0,
            7,
            Particle::DustPlume,
        );
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
        args.world.emit_game_event_with_context(
            GameEvent::BlockChange.name(),
            args.position.to_centered_f64(),
            &GameEventContext::new(Some(args.player.as_ref()), None),
        );
        Some(BlockActionResult::Success)
    }

    fn insert_item(
        args: &mut UseWithItemArgs<'_>,
        block_entity: &Arc<dyn BlockEntity>,
        source: PotSource<'_>,
    ) -> PotInsertion {
        let Some(pot_entity) = block_entity
            .as_any()
            .downcast_ref::<DecoratedPotBlockEntity>()
        else {
            return PotInsertion::Stale;
        };

        let mode = args.player.gamemode.load();
        if mode == GameMode::Spectator || !Arc::ptr_eq(&args.player.world(), args.world) {
            return PotInsertion::Stale;
        }
        let hand = match source {
            PotSource::Hand(hand) => Some(hand),
            PotSource::Supplied(hand) => hand.filter(|hand| hand.stack.uid == args.item_stack.uid),
        };
        if hand.is_some_and(|hand| {
            !hand.stack.are_equal(args.item_stack) || !hand.is_current(args.player)
        }) {
            return PotInsertion::Stale;
        }
        // Loot generation can change the hand before the supplied stack is split.
        if pot_entity.unpack_loot_table()
            && let PotSource::Supplied(snapshot) = source
            && snapshot.is_none_or(|snapshot| {
                !snapshot.stack.are_equal(args.item_stack) || !snapshot.is_current(args.player)
            })
        {
            return PotInsertion::Stale;
        }
        let _hold = args.world.level.hold_unloads();
        let chunk = args.position.chunk_position();
        if !args.world.level.is_chunk_loaded(&chunk) {
            return PotInsertion::Stale;
        }
        let mut outcome = PotInsertion::Stale;
        pot_entity.update_stack(0, &mut |stored| {
            // Removal releases the live map before it locks the pot to scatter its items.
            // Keep the entry published from the identity check through both slot writes.
            let Some(live) = args.world.block_entities.get(&chunk) else {
                return false;
            };
            if !live
                .get(args.position)
                .is_some_and(|entity| Arc::ptr_eq(entity, block_entity))
                || args.player.gamemode.load() != mode
                || !Arc::ptr_eq(&args.player.world(), args.world)
                || hand.is_some_and(|hand| !hand.is_current(args.player))
            {
                return false;
            }
            if args.item_stack.is_empty()
                || (!stored.is_empty()
                    && (!stored.are_items_and_components_equal(args.item_stack)
                        || stored.item_count >= stored.get_max_stack_size()))
            {
                outcome = PotInsertion::Fallback;
                return false;
            }
            let inserted = match source {
                PotSource::Hand(hand) => {
                    if !hand.commit(args.player) {
                        return false;
                    }
                    args.item_stack.copy_with_count(1)
                }
                PotSource::Supplied(_) => args.item_stack.split_unless_creative(mode, 1),
            };
            if stored.is_empty() {
                *stored = inserted;
            } else {
                stored.increment(1);
            }
            pot_entity.dirty.store(true, Ordering::Relaxed);
            outcome = PotInsertion::Inserted(
                f32::from(stored.item_count) / f32::from(stored.get_max_stack_size()),
            );
            true
        });
        outcome
    }

    pub(crate) fn will_destroy(
        world: &Arc<World>,
        position: &BlockPos,
        state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        breaker: Option<&dyn EntityBase>,
    ) -> Option<&'static BlockState> {
        if state.id.to_block() != &Block::DECORATED_POT {
            return Some(state);
        }
        if let Some(player) = cause {
            let tool = player.inventory().held_item();
            if !tool
                .item
                .has_tag(&tag::Item::MINECRAFT_BREAKS_DECORATED_POTS)
                || tool.has_enchantment_tag(
                    &tag::Enchantment::MINECRAFT_PREVENTS_DECORATED_POT_SHATTERING,
                )
            {
                return Some(state);
            }
        } else if let Some(projectile) =
            breaker.filter(|entity| entity.get_projectile_owner().is_some())
        {
            // BlockBreakEvent can change the NBT matched by can_break without changing the state.
            if !may_interact(projectile, world, position) || !may_break(projectile, world, position)
            {
                return None;
            }
        } else {
            return Some(state);
        }

        let mut props = DecoratedPotLikeProperties::from_state_id(state.id);
        props.cracked = true;
        let cracked = props.to_state_id(&Block::DECORATED_POT);
        world.set_block_state(
            position,
            cracked,
            BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
        );
        Some(BlockState::from_id(cracked))
    }
}

impl BlockBehaviour for DecoratedPotBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = DecoratedPotLikeProperties::from_state_id(args.block.default_state.id);
        props.facing = args.player.living_entity.entity.get_horizontal_facing();
        let (fluid, state) = args.world.get_fluid_and_fluid_state(args.position);
        props.waterlogged = fluid.matches_type(&Fluid::WATER) && state.is_source;
        props.to_state_id(args.block)
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let props = DecoratedPotLikeProperties::from_state_id(args.state_id);
        if props.waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn use_with_item(&self, mut args: UseWithItemArgs<'_>) -> BlockActionResult {
        let Some(pot) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Fail;
        };
        // The public registry caller reconciles the supplied remainder with its own inventory.
        let snapshot = args
            .player
            .inventory()
            .equipment_slot_index(args.equipment_slot)
            .map(|slot| PlacementSource::from_slot(args.player, slot));
        Self::use_on_pot(&mut args, &pot, PotSource::Supplied(snapshot.as_ref()))
            .unwrap_or(BlockActionResult::Fail)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && block_entity
                .as_any()
                .downcast_ref::<DecoratedPotBlockEntity>()
                .is_some()
        {
            args.world.play_sound(
                Sound::BlockDecoratedPotInsertFail,
                SoundCategory::Blocks,
                &args.position.to_centered_f64(),
            );
            args.world.add_synced_block_event(
                *args.position,
                &Block::DECORATED_POT,
                EVENT_POT_WOBBLES,
                WOBBLE_NEGATIVE,
            );
            args.world.emit_game_event_with_context(
                GameEvent::BlockChange.name(),
                args.position.to_centered_f64(),
                &GameEventContext::new(Some(args.player.as_ref()), None),
            );
            return BlockActionResult::Success;
        }
        BlockActionResult::Pass
    }

    fn on_synced_block_event(&self, args: OnSyncedBlockEventArgs<'_>) -> bool {
        if args.r#type != EVENT_POT_WOBBLES || args.data > WOBBLE_NEGATIVE {
            return false;
        }
        let Some(entity) = args.world.get_block_entity(args.position) else {
            return false;
        };
        let Some(pot) = entity.as_any().downcast_ref::<DecoratedPotBlockEntity>() else {
            return false;
        };
        *pot.last_wobble
            .lock()
            .unwrap_or_else(PoisonError::into_inner) =
            Some((args.world.get_world_age(), args.data));
        true
    }

    fn on_projectile_hit(&self, args: OnProjectileHitArgs<'_>) {
        if may_interact(args.projectile, args.world, args.position)
            && may_break(args.projectile, args.world, args.position)
            && let Some(broken) = args.world.break_block_if_state(
                args.position,
                args.state.id,
                BlockFlags::NOTIFY_ALL,
                Some(args.projectile),
            )
        {
            args.world.emit_game_event_with_context(
                GameEvent::BlockDestroy.name(),
                args.position.to_centered_f64(),
                &GameEventContext::new(Some(args.projectile), Some(BlockState::from_id(broken))),
            );
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world
            .update_neighbour_for_output_signal(args.position, args.block);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        Some(crate::block::container_comparator_output(&args).unwrap_or(0))
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}
