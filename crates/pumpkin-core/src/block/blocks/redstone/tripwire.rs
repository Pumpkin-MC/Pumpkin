use std::sync::Arc;

use pumpkin_data::item::Item;
use pumpkin_data::{
    Block, BlockDirection, BlockState, BlockStateId, block_properties::HorizontalFacing,
};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};
use pumpkin_world::{tick::TickPriority, world::BlockFlags};

use crate::{
    block::{
        BlockBehaviour, GetInsideCollisionShapeArgs, GetStateForNeighborUpdateArgs,
        OnEntityCollisionArgs, OnPlaceArgs, OnScheduledTickArgs, OnStateReplacedArgs, PlacedArgs,
    },
    entity::{EntityBase, player::Player},
    world::World,
};

use super::tripwire_hook::TripwireHookBlock;

type TripwireProperties = pumpkin_data::block_properties::TripwireLikeProperties;
type TripwireHookProperties = pumpkin_data::block_properties::TripwireHookLikeProperties;

#[pumpkin_block("minecraft:tripwire")]
pub struct TripwireBlock;

impl BlockBehaviour for TripwireBlock {
    fn get_inside_collision_shape(&self, args: GetInsideCollisionShapeArgs<'_>) -> BoundingBox {
        let props = TripwireProperties::from_state_id(args.state.id);
        if props.attached {
            BoundingBox::new(
                Vector3::new(0.0, 0.0625, 0.0),
                Vector3::new(1.0, 0.15625, 1.0),
            )
        } else {
            BoundingBox::new(Vector3::new(0.0, 0.0, 0.0), Vector3::new(1.0, 0.5, 1.0))
        }
    }

    fn on_entity_collision(&self, args: OnEntityCollisionArgs<'_>) {
        if args.entity.is_spectator() || args.entity.is_ignoring_block_triggers() {
            return;
        }
        let mut props = TripwireProperties::from_state_id(args.state.id);
        if props.powered
            || args
                .world
                .is_block_tick_scheduled(args.position, args.block)
        {
            return;
        }
        props.powered = true;

        let state_id = props.to_state_id(args.block);
        args.world
            .set_block_state(args.position, state_id, BlockFlags::NOTIFY_ALL);

        Self::update(args.world, args.position, state_id);

        args.world
            .schedule_block_tick(args.block, *args.position, 10, TickPriority::Normal);
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let [connect_north, connect_east, connect_south, connect_west] = [
            BlockDirection::North,
            BlockDirection::East,
            BlockDirection::South,
            BlockDirection::West,
        ]
        .map(|dir| {
            let current_pos = args.position.offset(dir.to_offset());
            let state_id = args.world.get_block_state_id(&current_pos);
            Self::should_connect_to(state_id, dir)
        });

        let mut props = TripwireProperties::from_state_id(args.block.default_state.id);

        props.north = connect_north;
        props.south = connect_south;
        props.west = connect_west;
        props.east = connect_east;

        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if Block::from_state_id(args.old_state_id) == Block::from_state_id(args.state_id) {
            return;
        }

        Self::update(args.world, args.position, args.state_id);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        args.direction
            .to_horizontal_facing()
            .map_or(args.state_id, |facing| {
                let mut props = TripwireProperties::from_state_id(args.state_id);
                *match facing {
                    HorizontalFacing::North => &mut props.north,
                    HorizontalFacing::South => &mut props.south,
                    HorizontalFacing::West => &mut props.west,
                    HorizontalFacing::East => &mut props.east,
                } = Self::should_connect_to(args.neighbor_state_id, args.direction);
                props.to_state_id(args.block)
            })
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);

        let mut props = TripwireProperties::from_state_id(state_id);
        if !props.powered {
            return;
        }

        let aabb = BoundingBox::from_block(args.position);
        let has_entity = args
            .world
            .get_entities_at_box(&aabb)
            .iter()
            .any(|e| !e.get_entity().is_spectator() && !e.is_ignoring_block_triggers())
            || args
                .world
                .get_players_at_box(&aabb)
                .iter()
                .any(|p| !p.get_entity().is_spectator());
        if has_entity {
            args.world
                .schedule_block_tick(args.block, *args.position, 10, TickPriority::Normal);
        } else {
            props.powered = false;
            let state_id = props.to_state_id(args.block);
            args.world
                .set_block_state(args.position, state_id, BlockFlags::NOTIFY_ALL);
            Self::update(args.world, args.position, state_id);
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if args.moved {
            return;
        }
        let mut props = TripwireProperties::from_state_id(args.old_state_id);
        props.powered = true;
        let removed_state_id = props.to_state_id(args.block);
        Self::update(args.world, args.position, removed_state_id);
    }
}

impl TripwireBlock {
    /// Vanilla `TripWireBlock.playerWillDestroy`: shears disarm the wire before it is removed,
    /// so the removal does not trip the hooks. Returns the state now in the world.
    pub(crate) fn player_will_destroy(
        world: &Arc<World>,
        position: &BlockPos,
        state: &'static BlockState,
        cause: Option<&Arc<Player>>,
    ) -> &'static BlockState {
        let Some(player) = cause.filter(|player| {
            state.id.to_block() == &Block::TRIPWIRE
                && player.inventory().held_item().get_item() == &Item::SHEARS
        }) else {
            return state;
        };
        let mut props = TripwireProperties::from_state_id(state.id);
        props.disarmed = true;
        let disarmed = props.to_state_id(&Block::TRIPWIRE);
        world.set_block_state(
            position,
            disarmed,
            BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
        );
        // The write's shape updates can reconnect the wire, and the break rechecks the state.
        let current = world.get_block_state(position);
        world.game_event(
            Some(player.as_ref()),
            pumpkin_data::game_event::GameEvent::Shear,
            position.to_centered_f64(),
        );
        // TODO: Deduct 1 durability from held shears (skip in Creative mode).
        if current.id.to_block() == &Block::TRIPWIRE {
            current
        } else {
            BlockState::from_id(disarmed)
        }
    }

    fn update(world: &Arc<World>, pos: &BlockPos, state_id: BlockStateId) {
        for dir in [BlockDirection::South, BlockDirection::West] {
            for i in 1..42 {
                let current_pos = pos.offset_dir(dir.to_offset(), i);
                let (current_block, current_state) = world.get_block_and_state_id(&current_pos);
                if current_block == &Block::TRIPWIRE_HOOK {
                    let current_props = TripwireHookProperties::from_state_id(current_state);
                    if dir
                        .opposite()
                        .to_horizontal_facing()
                        .is_some_and(|f| current_props.facing == f)
                    {
                        TripwireHookBlock::update(
                            world,
                            current_pos,
                            current_state,
                            false,
                            true,
                            i,
                            Some(state_id),
                        );
                    }
                    break;
                }
                if current_block != &Block::TRIPWIRE {
                    break;
                }
            }
        }
    }

    #[must_use]
    pub fn should_connect_to(state_id: BlockStateId, facing: BlockDirection) -> bool {
        let block = Block::from_state_id(state_id);
        if block == &Block::TRIPWIRE_HOOK {
            let props = TripwireHookProperties::from_state_id(state_id);
            Some(props.facing) == facing.opposite().to_horizontal_facing()
        } else {
            block == &Block::TRIPWIRE
        }
    }
}
