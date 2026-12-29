use rand::{Rng, RngExt, rng};
use std::sync::Arc;
use std::sync::Mutex;

use crate::block::blocks::redstone::block_receives_redstone_power;
use crate::block::entities::crafter::CrafterBlockEntity;
use crate::block::entities::hopper::HopperBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetComparatorOutputArgs, GetScreenHandlerFactoryArgs, NormalUseArgs,
    OnNeighborUpdateArgs, OnPlaceArgs, OnScheduledTickArgs, PlacedArgs,
};
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::world::World;
use pumpkin_data::block_properties::{CrafterLikeProperties, HorizontalFacing, Orientation};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::translation;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockDirection, BlockStateId, FacingExt};
use pumpkin_inventory::crafter_screen_handler::CrafterScreenHandler;
use pumpkin_inventory::crafting::crafting_screen_handler::match_crafting_recipe;
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
use pumpkin_inventory::crafting::recipes::RecipeInputInventory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_inventory::screen_handler::{
    InventoryPlayer, ScreenHandlerFactory, SharedScreenHandler,
};
use pumpkin_inventory::{Inventory, PropertyDelegate};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

struct CrafterScreenFactory {
    crafter: Arc<CrafterBlockEntity>,
    recipe_manager: Arc<crate::server::RecipeManager>,
}

impl ScreenHandlerFactory for CrafterScreenFactory {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let container: Arc<dyn RecipeInputInventory> = self.crafter.clone();
        let property_delegate: Arc<dyn PropertyDelegate> = self.crafter.clone();
        let recipe_provider: Arc<dyn RecipeProvider> = self.recipe_manager.clone();
        let handler = CrafterScreenHandler::new(
            sync_id,
            player_inventory,
            container,
            property_delegate,
            Some(recipe_provider),
            player.is_spectator(),
        );
        let screen_handler_arc = Arc::new(Mutex::new(handler));

        Some(screen_handler_arc as SharedScreenHandler)
    }

    fn get_display_name(&self) -> TextComponent {
        pumpkin_macros::translate_cross!(
            translation::java::CONTAINER_CRAFTER,
            translation::bedrock::CONTAINER_CRAFTER
        )
    }
}

fn triangle<R: Rng>(rng: &mut R, min: f64, max: f64) -> f64 {
    (rng.random::<f64>() - rng.random::<f64>()).mul_add(max, min)
}

const fn orientation_to_front(orientation: Orientation) -> BlockDirection {
    match orientation {
        Orientation::DownEast
        | Orientation::DownNorth
        | Orientation::DownSouth
        | Orientation::DownWest => BlockDirection::Down,
        Orientation::UpEast | Orientation::UpNorth | Orientation::UpSouth | Orientation::UpWest => {
            BlockDirection::Up
        }
        Orientation::NorthUp => BlockDirection::North,
        Orientation::SouthUp => BlockDirection::South,
        Orientation::WestUp => BlockDirection::West,
        Orientation::EastUp => BlockDirection::East,
    }
}

const fn to_normal_direction(direction: BlockDirection) -> Vector3<f64> {
    match direction {
        BlockDirection::North => Vector3::new(0., 0., -1.),
        BlockDirection::East => Vector3::new(1., 0., 0.),
        BlockDirection::South => Vector3::new(0., 0., 1.),
        BlockDirection::West => Vector3::new(-1., 0., 0.),
        BlockDirection::Up => Vector3::new(0., 1., 0.),
        BlockDirection::Down => Vector3::new(0., -1., 0.),
    }
}

const fn to_data3d(direction: BlockDirection) -> i32 {
    match direction {
        BlockDirection::Down => 0,
        BlockDirection::Up => 1,
        BlockDirection::North => 2,
        BlockDirection::South => 3,
        BlockDirection::West => 4,
        BlockDirection::East => 5,
    }
}

#[pumpkin_block("minecraft:crafter")]
pub struct CrafterBlock;

impl CrafterBlock {
    pub const CRAFTING_TICK_DELAY: u8 = 4;
    pub const MAX_CRAFTING_TICKS: i32 = 6;

    #[expect(clippy::too_many_lines)]
    fn dispense_from(world: &Arc<World>, pos: &BlockPos, block: &Block) {
        let Some(block_entity) = world.get_block_entity(pos) else {
            return;
        };
        let Some(crafter) = block_entity.as_any().downcast_ref::<CrafterBlockEntity>() else {
            return;
        };

        let server = world.server.upgrade();
        let recipe = match_crafting_recipe(
            crafter,
            server
                .as_deref()
                .map(|s| &*s.recipe_manager as &dyn RecipeProvider),
        );
        if let Some(recipe_result) = recipe
            && Item::from_registry_key(
                recipe_result
                    .item_id
                    .strip_prefix("minecraft:")
                    .unwrap_or(&recipe_result.item_id),
            )
            .is_some()
            && recipe_result.count > 0
        {
            let state = world.get_block_state(pos);
            let mut props = CrafterLikeProperties::from_state_id(state.id);

            crafter.set_crafting_ticks_remaining(Self::MAX_CRAFTING_TICKS);
            props.crafting = true;
            world.set_block_state(pos, props.to_state_id(block), BlockFlags::NOTIFY_LISTENERS);

            let mut result_stack = recipe_result.to_item_stack();
            if let Some(server) = server.as_deref() {
                crate::world::map::resolve_map_post_processing(&mut result_stack, server);
            }
            let matched_recipe_id = recipe_result
                .recipe_id
                .clone()
                .or_else(|| Some(format!("minecraft:{}", result_stack.item.registry_key)));
            if let Some(server) = server {
                let initial_stack = result_stack.clone();
                let mut event =
                    crate::plugin::api::events::block::crafter_craft::CrafterCraftEvent::new(
                        *pos,
                        world.clone(),
                        result_stack.clone(),
                    );
                event.recipe_id.clone_from(&matched_recipe_id);
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    return;
                }
                let output_changed = event
                    .output
                    .as_ref()
                    .is_none_or(|stack| !stack.is_same_stack(&initial_stack));
                let next_stack = if !output_changed && !event.result.is_same_stack(&initial_stack) {
                    event.result
                } else {
                    match event.output {
                        Some(stack) => stack,
                        None => return,
                    }
                };
                if next_stack.is_empty() {
                    return;
                }
                result_stack = next_stack;
            }
            Self::dispense_item(world, pos, crafter, &mut result_stack, props.orientation);

            let recipe_id = matched_recipe_id
                .unwrap_or_else(|| format!("minecraft:{}", result_stack.item.registry_key));
            let center_pos = pos.to_centered_f64();
            let players = world.players.load();
            for player in players.iter() {
                let p = player.position();
                if (p.x - center_pos.x).abs() <= 8.5
                    && (p.y - center_pos.y).abs() <= 8.5
                    && (p.z - center_pos.z).abs() <= 8.5
                {
                    player.trigger_advancement(
                        crate::entity::player::advancement::trigger::AdvancementTrigger::CrafterRecipeCrafted {
                            recipe_id: recipe_id.clone(),
                        },
                    );
                }
            }

            for i in 0..CrafterBlockEntity::INVENTORY_SIZE {
                let stack = crafter.get_stack(i);
                if !stack.is_empty()
                    && let Some(mut remainder_stack) =
                        recipe_result.remaining_item_for_slot(i, &stack)
                {
                    Self::dispense_item(
                        world,
                        pos,
                        crafter,
                        &mut remainder_stack,
                        props.orientation,
                    );
                }
            }

            for i in 0..CrafterBlockEntity::INVENTORY_SIZE {
                let mut stack = crafter.get_stack(i);
                if !stack.is_empty() {
                    stack.decrement(1);
                    crafter.set_stack(i, stack);
                }
            }
            crafter.mark_dirty();
        } else {
            world.sync_world_event(WorldEvent::SoundCrafterFail, *pos, 0);
        }
    }

    fn dispense_item(
        world: &Arc<World>,
        pos: &BlockPos,
        crafter: &CrafterBlockEntity,
        stack: &mut ItemStack,
        orientation: Orientation,
    ) {
        let direction = orientation_to_front(orientation);
        let opposite_dir = direction.opposite();
        let target_pos = pos.offset(direction.to_offset());

        if let Some(target_inv) = HopperBlockEntity::get_container_at(world, &target_pos) {
            let max_stack = target_inv
                .get_max_count_per_stack()
                .min(stack.get_max_stack_size());
            let is_crafter = target_inv.as_any().is::<CrafterBlockEntity>();
            if is_crafter || stack.item_count > max_stack {
                while !stack.is_empty() {
                    let one_item = stack.split(1);
                    if !HopperBlockEntity::add_item(
                        Some(crafter),
                        target_inv.as_ref(),
                        one_item.clone(),
                        Some(opposite_dir),
                    )
                    .is_empty()
                    {
                        stack.item_count += one_item.item_count;
                        break;
                    }
                }
            } else {
                while !stack.is_empty() {
                    let old_count = stack.item_count;
                    let moved = std::mem::replace(stack, ItemStack::EMPTY.clone());
                    *stack = HopperBlockEntity::add_item(
                        Some(crafter),
                        target_inv.as_ref(),
                        moved,
                        Some(opposite_dir),
                    );
                    if stack.item_count == old_count {
                        break;
                    }
                }
            }
        }

        if !stack.is_empty() {
            let drop_stack = stack.split(stack.item_count);
            let facing_normal = to_normal_direction(direction);
            let mut spawn_pos = pos.to_centered_f64().add(&(facing_normal * 0.7));
            spawn_pos.y -= match direction {
                BlockDirection::Up | BlockDirection::Down => 0.125,
                _ => 0.15625,
            };

            let entity = Entity::new(world.clone(), spawn_pos, &EntityType::ITEM);
            let rd = rng().random::<f64>().mul_add(0.1, 0.2);
            let velocity = Vector3::new(
                triangle(&mut rng(), facing_normal.x * rd, 0.017_227_5 * 6.),
                triangle(&mut rng(), 0.2, 0.017_227_5 * 6.),
                triangle(&mut rng(), facing_normal.z * rd, 0.017_227_5 * 6.),
            );

            let item_entity = Arc::new(ItemEntity::new_with_velocity(
                entity, drop_stack, velocity, 40,
            ));
            world.spawn_entity(item_entity);

            world.sync_world_event(WorldEvent::SoundCrafterCraft, *pos, 0);
            world.sync_world_event(
                WorldEvent::ParticlesShootWhiteSmoke,
                *pos,
                to_data3d(direction),
            );
        }
    }
}

impl BlockBehaviour for CrafterBlock {
    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if let Some(factory) = self.get_screen_handler_factory(GetScreenHandlerFactoryArgs {
            server: args.server,
            world: args.world,
            block: args.block,
            position: args.position,
            player: args.player,
        }) {
            args.player
                .open_handled_screen(factory.as_ref(), Some(*args.position));
        }
        BlockActionResult::Success
    }

    fn get_screen_handler_factory(
        &self,
        args: GetScreenHandlerFactoryArgs<'_>,
    ) -> Option<Box<dyn ScreenHandlerFactory>> {
        let block_entity = args.world.get_block_entity(args.position)?;
        let crafter = Arc::downcast::<CrafterBlockEntity>(block_entity).ok()?;
        Some(Box::new(CrafterScreenFactory {
            crafter,
            recipe_manager: args.server.recipe_manager.clone(),
        }))
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = CrafterLikeProperties::default(args.block);
        let facing = args
            .player
            .living_entity
            .entity
            .get_facing()
            .opposite()
            .to_block_direction();
        let horizontal = args.player.living_entity.entity.get_horizontal_facing();
        props.orientation = match facing {
            BlockDirection::Down => match horizontal {
                HorizontalFacing::North => Orientation::DownSouth,
                HorizontalFacing::South => Orientation::DownNorth,
                HorizontalFacing::East => Orientation::DownWest,
                HorizontalFacing::West => Orientation::DownEast,
            },
            BlockDirection::Up => match horizontal {
                HorizontalFacing::North => Orientation::UpNorth,
                HorizontalFacing::South => Orientation::UpSouth,
                HorizontalFacing::East => Orientation::UpEast,
                HorizontalFacing::West => Orientation::UpWest,
            },
            BlockDirection::North => Orientation::NorthUp,
            BlockDirection::South => Orientation::SouthUp,
            BlockDirection::East => Orientation::EastUp,
            BlockDirection::West => Orientation::WestUp,
        };
        props.triggered = block_receives_redstone_power(args.world, args.position);
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        let state = args.world.get_block_state(args.position);
        let props = CrafterLikeProperties::from_state_id(state.id);

        if props.triggered {
            args.world.schedule_block_tick(
                args.block,
                *args.position,
                Self::CRAFTING_TICK_DELAY,
                TickPriority::Normal,
            );
        }
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        let powered = block_receives_redstone_power(args.world, args.position);
        let state_id = args.world.get_block_state(args.position).id;
        let mut props = CrafterLikeProperties::from_state_id(state_id);

        if powered == props.triggered {
            return;
        }
        let Some(powered) = crate::block::blocks::redstone::fire_block_redstone_event(
            args.world,
            *args.position,
            state_id,
            props.triggered,
            powered,
        ) else {
            return;
        };

        if powered && !props.triggered {
            props.triggered = true;
            if args
                .world
                .set_block_state_if(
                    args.position,
                    props.to_state_id(args.block),
                    BlockFlags::NOTIFY_LISTENERS,
                    |current| current == state_id,
                )
                .is_some()
            {
                args.world.schedule_block_tick(
                    args.block,
                    *args.position,
                    Self::CRAFTING_TICK_DELAY,
                    TickPriority::Normal,
                );
                if let Some(be) = args.world.get_block_entity(args.position)
                    && let Some(crafter) = be.as_any().downcast_ref::<CrafterBlockEntity>()
                {
                    crafter.set_triggered(true);
                }
            }
        } else if !powered && props.triggered {
            props.triggered = false;
            props.crafting = false;
            if args
                .world
                .set_block_state_if(
                    args.position,
                    props.to_state_id(args.block),
                    BlockFlags::NOTIFY_LISTENERS,
                    |current| current == state_id,
                )
                .is_some()
                && let Some(be) = args.world.get_block_entity(args.position)
                && let Some(crafter) = be.as_any().downcast_ref::<CrafterBlockEntity>()
            {
                crafter.set_triggered(false);
            }
        }
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        Self::dispense_from(args.world, args.position, args.block);
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        if let Some(block_entity) = args.world.get_block_entity(args.position) {
            let crafter = block_entity.as_any().downcast_ref::<CrafterBlockEntity>()?;
            Some(crafter.get_redstone_signal())
        } else {
            None
        }
    }
}
