use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::block_properties::{SnowLikeProperties, WaterLikeProperties};
use pumpkin_data::data_component_impl::{BlockEntityDataImpl, BlockStateImpl, CanPlaceOnImpl};
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId, translation};
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::{TextComponent, color::NamedColor};
use pumpkin_util::{GameMode, Hand};
use pumpkin_world::world::BlockFlags;

use crate::block::blocks::command::CommandBlock;
use crate::block::entities::{
    block_entity_from_nbt, command_block::CommandBlockEntity, hanging_sign::HangingSignBlockEntity,
    mob_spawner::MobSpawnerBlockEntity, sign::SignBlockEntity,
    trial_spawner::TrialSpawnerBlockEntity,
};
use crate::block::registry::{BlockRegistry, PlacementPair};
use crate::block::{BlockIsReplacing, BlockPlaceContext};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::plugin::block::block_can_build::BlockCanBuildEvent;
use crate::plugin::block::block_place::BlockPlaceEvent;
use crate::server::Server;
use crate::world::World;
use crate::world::game_event::GameEventContext;

#[derive(Debug)]
pub enum BlockPlacingError {
    InvalidGamemode,
    BlockOutOfWorld,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PlacementCommit {
    primary: (BlockPos, BlockStateId),
    companion: Option<(BlockPos, BlockStateId)>,
}

/// Candidate cells as observed before block and item callbacks choose a destination.
#[derive(Clone, Copy)]
pub(crate) struct PlacementStates {
    pub(crate) clicked: BlockStateId,
    adjacent: Option<BlockStateId>,
    pair: Option<PlacementPair>,
    companions: [[Option<BlockStateId>; 4]; 2],
    pub(crate) epoch: usize,
}

impl PlacementStates {
    pub(crate) fn refresh_cells(self, world: &World, clicked: BlockPos, face: BlockDirection) {
        let adjacent = clicked.offset(face.to_offset());
        world.refresh_pending_block_update(clicked, Some(self.clicked), self.epoch);
        world.refresh_pending_block_update(adjacent, self.adjacent, self.epoch);
        if let Some(pair) = self.pair {
            // The two origins are adjacent, so their neighbor sets are disjoint.
            for (origin, row) in [clicked, adjacent].into_iter().zip(self.companions) {
                for (direction, old) in pair.directions().iter().zip(row) {
                    let pos = origin.offset(direction.to_offset());
                    if pos != clicked && pos != adjacent && old.is_some() {
                        world.refresh_pending_block_update(pos, old, self.epoch);
                    }
                }
            }
        }
    }

    // Listeners can flush either half and silently replace it after the commit.
    pub(crate) fn refresh_after_placement(
        mut self,
        world: &World,
        clicked: BlockPos,
        face: BlockDirection,
        commit: PlacementCommit,
    ) {
        let (position, placed) = commit.primary;
        let adjacent = clicked.offset(face.to_offset());
        if position == clicked {
            self.clicked = placed;
        } else {
            self.adjacent = Some(placed);
        }
        if let Some((pos, state)) = commit.companion {
            if pos == clicked {
                self.clicked = state;
            } else if pos == adjacent {
                self.adjacent = Some(state);
            } else if let Some(pair) = self.pair
                && let Some(index) = pair
                    .directions()
                    .iter()
                    .position(|dir| position.offset(dir.to_offset()) == pos)
            {
                self.companions[usize::from(position != clicked)][index] = Some(state);
            }
        }
        self.refresh_cells(world, clicked, face);
    }

    pub(crate) fn capture(
        world: &World,
        position: BlockPos,
        face: BlockDirection,
        clicked: BlockStateId,
        placed: Option<&Block>,
    ) -> Self {
        let adjacent = position.offset(face.to_offset());
        let mut states = Self {
            clicked,
            epoch: world.block_update_epoch(),
            adjacent: world.get_block_state_id_if_loaded(&adjacent),
            pair: placed.and_then(|block| world.block_registry.placement_pair(block)),
            companions: [[None; 4]; 2],
        };
        // Selection and facing can change in a callback. Only paired items need
        // snapshots beyond the two cells predicted by the client.
        if let Some(pair) = states.pair {
            for (origin, row) in [position, adjacent].into_iter().zip(&mut states.companions) {
                for (direction, slot) in pair.directions().iter().zip(row) {
                    let pos = origin.offset(direction.to_offset());
                    *slot = if pos == position {
                        Some(clicked)
                    } else if pos == adjacent {
                        states.adjacent
                    } else {
                        world.get_block_state_id_if_loaded(&pos)
                    };
                }
            }
        }
        states
    }
}

/// Physical hand captured before interaction callbacks or client inventory predictions.
pub(crate) struct PlacementSource {
    pub slot: usize,
    pub stack: ItemStack,
    mode: GameMode,
    world: Arc<World>,
}

impl PlacementSource {
    pub fn capture(player: &Player, hand: Hand) -> Self {
        let inventory = player.inventory();
        let slot = match hand {
            Hand::Right => usize::from(inventory.get_selected_slot()),
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        Self::from_slot(player, slot)
    }

    pub fn from_slot(player: &Player, slot: usize) -> Self {
        Self {
            slot,
            stack: player.inventory().get_slot(slot),
            mode: player.gamemode.load(),
            world: player.world(),
        }
    }

    fn in_hand(&self, player: &Player) -> bool {
        Arc::ptr_eq(&self.world, &player.world())
            && player.gamemode.load() == self.mode
            && (self.slot == PlayerInventory::OFF_HAND_SLOT
                || usize::from(player.inventory().get_selected_slot()) == self.slot)
    }

    pub const fn is_placement_item(&self) -> bool {
        !self.stack.is_empty() && Block::from_item_id(self.stack.item.id).is_some()
    }

    pub(crate) fn matches_stack(&self, stack: &ItemStack) -> bool {
        stack.uid == self.stack.uid && stack.are_equal(&self.stack)
    }

    pub fn is_current(&self, player: &Player) -> bool {
        let current = player.inventory().get_slot(self.slot);
        self.in_hand(player) && self.matches_stack(&current)
    }

    pub fn can_reconcile_pass(&self, player: &Player, stack: &ItemStack) -> bool {
        let inventory_only = if stack.is_empty() {
            !self.is_placement_item()
        } else {
            Block::from_item_id(stack.item.id).is_none()
        };
        inventory_only && self.is_current(player)
    }

    /// Once the entity exists, charge the original slot even if an event edited the same stack.
    pub(crate) fn consume_after_spawn(&self, player: &Player) {
        let mut remainder = self.stack.clone();
        remainder.decrement_unless_creative(self.mode, 1);
        player.commit_used_hand_stack(self.slot, &self.stack, &remainder);
    }

    // Only read atomic player state under the slot lock.
    pub(crate) fn commit(&self, player: &Player) -> bool {
        if self.stack.is_empty() || self.mode == GameMode::Spectator {
            return false;
        }
        let mut remainder = self.stack.clone();
        remainder.decrement_unless_creative(self.mode, 1);
        player.inventory().update_slot_with(self.slot, |current| {
            (self.matches_stack(current) && self.in_hand(player)).then_some(remainder)
        })
    }

    pub fn sync(&self, player: &Player) {
        player.sync_hand_slot(self.slot, player.inventory().get_slot(self.slot));
    }
}

fn can_place_on(stack: &ItemStack, block: &Block) -> bool {
    stack
        .get_data_component::<CanPlaceOnImpl>()
        .is_some_and(|predicate| predicate.matches_block(block))
}

pub(crate) fn can_replace_with_other_block(block: &Block, state: &BlockState) -> bool {
    // Vanilla SnowLayerBlock.canBeReplaced: only a single layer gives way to another item.
    if block == &Block::SNOW {
        return SnowLikeProperties::from_state_id(state.id).layers == 1;
    }
    // Sculk veins allow replacement by another block despite their state flag.
    block == &Block::SCULK_VEIN || state.replaceable()
}

fn entity_blocks_block_placement(entity: &dyn EntityBase) -> bool {
    let base_entity = entity.get_entity();
    if base_entity.is_removed()
        || base_entity.no_physics.load(Ordering::Relaxed)
        || entity.is_spectator()
    {
        return false;
    }

    entity.get_living_entity().is_some() || non_living_type_blocks_building(base_entity.entity_type)
}

/// Vanilla `Entity.blocksBuilding` for entities that are not living: set by `EndCrystal`,
/// `FallingBlockEntity`, `PrimedTnt`, `AbstractMinecart` and `AbstractBoat`.
fn non_living_type_blocks_building(entity_type: &EntityType) -> bool {
    entity_type == &EntityType::END_CRYSTAL
        || entity_type == &EntityType::FALLING_BLOCK
        || entity_type == &EntityType::TNT
        || entity_type.has_built_in_tag(&tag::EntityType::C_MINECARTS)
        || entity_type.boat.is_some()
}

fn has_blocking_entity_in_box(world: &World, placed_box: &BoundingBox) -> bool {
    let players = world.players.load();
    if players.iter().any(|player| {
        entity_blocks_block_placement(player.as_ref())
            && player
                .get_entity()
                .bounding_box
                .load()
                .intersects(placed_box)
    }) {
        return true;
    }

    world.entities.load().iter().any(|entity| {
        entity_blocks_block_placement(entity.as_ref())
            && entity
                .get_entity()
                .bounding_box
                .load()
                .intersects(placed_box)
    })
}

impl BlockRegistry {
    /// Mirrors vanilla `BlockPlaceContext`: where the placed block would go, or `None` when `canPlace()` is false.
    pub fn placement_target(
        &self,
        world: &World,
        player: &Player,
        placed_block: &Block,
        place_context: &BlockPlaceContext,
    ) -> Option<(BlockPos, BlockDirection, BlockIsReplacing)> {
        self.placement_target_with_state(
            world,
            player,
            placed_block,
            place_context,
            PlacementStates::capture(
                world,
                place_context.clicked_pos,
                place_context.clicked_face,
                world.get_block_state_id(&place_context.clicked_pos),
                None,
            ),
        )
        .map(|(pos, face, replacing, _)| (pos, face, replacing))
    }

    fn placement_target_with_state(
        &self,
        world: &World,
        player: &Player,
        placed_block: &Block,
        place_context: &BlockPlaceContext,
        states: PlacementStates,
    ) -> Option<(BlockPos, BlockDirection, BlockIsReplacing, BlockStateId)> {
        let clicked_block_pos = place_context.clicked_pos;
        let face = place_context.clicked_face;
        let (clicked_block, clicked_block_state) = BlockState::from_id_with_block(states.clicked);

        let replace_clicked_block = if clicked_block == placed_block {
            self.can_update_at(
                world,
                clicked_block,
                clicked_block_state.id,
                &clicked_block_pos,
                face,
                place_context,
                player,
            )
            .then_some(BlockIsReplacing::Itself(clicked_block_state.id))
        } else if can_replace_with_other_block(clicked_block, clicked_block_state) {
            if clicked_block == &Block::WATER {
                let water_props = WaterLikeProperties::from_state_id(clicked_block_state.id);
                Some(BlockIsReplacing::Water(water_props.level))
            } else {
                Some(BlockIsReplacing::Other)
            }
        } else {
            None
        };

        if let Some(replacing) = replace_clicked_block {
            return Some((
                clicked_block_pos,
                face.opposite(),
                replacing,
                clicked_block_state.id,
            ));
        }

        let block_pos = BlockPos(clicked_block_pos.0 + face.to_offset());
        let adjacent = states.adjacent?;
        if world.get_block_state_id_if_loaded(&block_pos) != Some(adjacent) {
            return None;
        }
        let (previous_block, previous_block_state) = BlockState::from_id_with_block(adjacent);

        let replace_previous_block = if previous_block == placed_block {
            self.can_update_at(
                world,
                previous_block,
                previous_block_state.id,
                &block_pos,
                face.opposite(),
                place_context,
                player,
            )
            .then_some(BlockIsReplacing::Itself(previous_block_state.id))
        } else {
            can_replace_with_other_block(previous_block, previous_block_state).then(|| {
                if previous_block == &Block::WATER {
                    let water_props = WaterLikeProperties::from_state_id(previous_block_state.id);
                    BlockIsReplacing::Water(water_props.level)
                } else {
                    BlockIsReplacing::None
                }
            })
        };

        replace_previous_block.map(|replacing| {
            (
                block_pos,
                face.opposite(),
                replacing,
                previous_block_state.id,
            )
        })
    }

    pub fn place_block(
        &self,
        player: &Arc<Player>,
        placed_block: &'static Block,
        server: &Arc<Server>,
        place_context: &BlockPlaceContext,
        held_stack: &ItemStack,
    ) -> Result<Option<(BlockPos, BlockStateId)>, BlockPlacingError> {
        let world = player.world();
        let clicked = place_context.clicked_pos;
        let face = place_context.clicked_face;
        let states = PlacementStates::capture(
            &world,
            clicked,
            face,
            world.get_block_and_state_id(&clicked).1,
            Some(placed_block),
        );
        let result = self.place_block_from(
            player,
            placed_block,
            server,
            place_context,
            held_stack,
            None,
        );
        if !matches!(result, Ok(Some(_))) {
            states.refresh_cells(&world, clicked, face);
        }
        result.map(|placement| placement.map(|commit| commit.primary))
    }

    #[expect(clippy::too_many_lines)]
    pub(crate) fn place_block_from(
        &self,
        player: &Arc<Player>,
        placed_block: &'static Block,
        server: &Arc<Server>,
        place_context: &BlockPlaceContext,
        held_stack: &ItemStack,
        source: Option<(&PlacementSource, PlacementStates)>,
    ) -> Result<Option<PlacementCommit>, BlockPlacingError> {
        let entity = &player.get_entity();
        let location = place_context.clicked_pos;
        let face = place_context.clicked_face;
        let clicked_block_pos = BlockPos(location.0);
        let world = entity.world.load_full();
        let (clicked_block, clicked_state) = world.get_block_and_state_id(&clicked_block_pos);
        let states = source.map_or_else(
            || {
                PlacementStates::capture(
                    &world,
                    clicked_block_pos,
                    face,
                    clicked_state,
                    Some(placed_block),
                )
            },
            |(_, states)| states,
        );
        if clicked_state != states.clicked {
            return Ok(None);
        }

        match player.gamemode.load() {
            GameMode::Spectator => {
                return Err(BlockPlacingError::InvalidGamemode);
            }
            GameMode::Adventure if !can_place_on(held_stack, clicked_block) => {
                return Err(BlockPlacingError::InvalidGamemode);
            }
            _ => {}
        }

        if location.0.y + face.to_offset().y < world.get_bottom_y() {
            return Err(BlockPlacingError::BlockOutOfWorld);
        }

        if location.0.y + face.to_offset().y > world.get_top_y() {
            player.send_system_message_raw(
                &TextComponent::translate_cross(
                    translation::java::BUILD_TOOHIGH,
                    translation::bedrock::BUILD_TOOHIGH,
                    vec![TextComponent::text((world.get_top_y()).to_string())],
                )
                .color_named(NamedColor::Red),
                true,
            );
            return Err(BlockPlacingError::BlockOutOfWorld);
        }

        let Some((final_block_pos, final_face, replacing, expected)) =
            self.placement_target_with_state(&world, player, placed_block, place_context, states)
        else {
            return Ok(None);
        };

        if world.is_in_spawn_protection(player, &final_block_pos) {
            player.send_system_message(&TextComponent::translate_cross(
                translation::java::BUILD_SPAWN_PROTECTION,
                translation::java::BUILD_SPAWN_PROTECTION,
                [TextComponent::text(player.gameprofile.name.clone())],
            ));
            return Ok(None);
        }

        if !self.can_place_at(
            Some(server),
            Some(&*world),
            &*world,
            Some(player),
            placed_block,
            placed_block.default_state,
            &final_block_pos,
            Some(final_face),
            Some(place_context),
        ) {
            return Ok(None);
        }

        let mut new_state = self.on_place(
            server,
            &world,
            player,
            placed_block,
            &final_block_pos,
            final_face,
            replacing,
            place_context,
        );

        // Mirror vanilla obstruction checks: only entities that block building should prevent
        // placement (e.g. arrows/xp orbs/displays/markers should not).
        let state = BlockState::from_id(new_state);
        let mut buildable = true;
        for shape in state.get_block_collision_shapes_at(&final_block_pos) {
            let placed_box = shape.at_pos(final_block_pos);

            if has_blocking_entity_in_box(world.as_ref(), &placed_box) {
                buildable = false;
                break;
            }
        }

        // Obstruction uses the natural placement shape, before the item's state overrides.
        if let Some(block_state_comp) = held_stack.get_data_component::<BlockStateImpl>() {
            // Wall variants can have different properties from the item's standing block.
            let block = new_state.to_block();
            for (key, value) in block_state_comp.properties.iter() {
                if let Ok(property) = block.parse_property(key, value) {
                    new_state = block
                        .with_property(new_state, property)
                        .unwrap_or(new_state);
                }
            }
        }

        let companion = if let Some(pair) = self.placement_pair(new_state.to_block())
            && let Some((pos, state)) = pair.companion(&world, final_block_pos, new_state)
        {
            let row = usize::from(final_block_pos != clicked_block_pos);
            let old = pair
                .directions()
                .iter()
                .position(|dir| final_block_pos.offset(dir.to_offset()) == pos)
                .and_then(|index| states.companions[row][index]);
            let Some(old) = old.filter(|id| BlockState::from_id(*id).replaceable()) else {
                return Ok(None);
            };
            Some((pos, old, state))
        } else {
            None
        };

        let mut can_build_event = BlockCanBuildEvent {
            block_to_build: placed_block,
            buildable,
            player: player.clone(),
            block: clicked_block,
            cancelled: false,
        };
        can_build_event = server.plugin_manager.fire_blocking(server, can_build_event);
        if can_build_event.cancelled
            || !can_build_event.buildable
            || !Arc::ptr_eq(&player.world(), &world)
        {
            return Ok(None);
        }

        let mut event = BlockPlaceEvent::new(
            player.clone(),
            placed_block,
            clicked_block,
            final_block_pos,
            true,
        );
        event = server.plugin_manager.fire_blocking(server, event);
        if event.cancelled || !Arc::ptr_eq(&player.world(), &world) {
            return Ok(None);
        }

        let mode = player.gamemode.load();
        if mode == GameMode::Spectator
            || (final_block_pos != clicked_block_pos
                && world.get_block_state_id_if_loaded(&clicked_block_pos) != Some(clicked_state))
            || (mode == GameMode::Adventure
                && !can_place_on(held_stack, world.get_block(&clicked_block_pos)))
        {
            return Ok(None);
        }

        // A placement callback may have replaced the validated target, even with the same block.
        let debit = || {
            Arc::ptr_eq(&world, &player.world())
                && player.gamemode.load() == mode
                && source.is_none_or(|(source, _)| source.commit(player))
        };
        let committed = if let Some((pos, old, state)) = companion {
            world.place_block_pair_if(
                [(final_block_pos, expected, new_state), (pos, old, state)],
                debit,
            )
        } else {
            world
                .set_block_state_if(
                    &final_block_pos,
                    new_state,
                    BlockFlags::NOTIFY_ALL,
                    |current| current == expected && current != new_state && debit(),
                )
                .is_some()
        };
        if !committed {
            return Ok(None);
        }

        world.play_bedrock_level_sound(
            "place",
            &final_block_pos.to_centered_f64(),
            BlockState::to_be_network_id(new_state) as i32,
        );

        // Placement hooks can replace the block before item data is applied.
        let placed_state = || {
            world
                .get_block_state_id_if_loaded(&final_block_pos)
                .filter(|state| state.to_block() == new_state.to_block())
        };
        if !held_stack.is_empty()
            && new_state.to_block().has_block_entity()
            && placed_state().is_some()
        {
            let data = held_stack.get_data_component::<BlockEntityDataImpl>();
            if let Some(block_entity_data) = data
                && let Some(existing_be) = world.get_block_entity(&final_block_pos)
            {
                let expected_id = existing_be
                    .resource_location()
                    .strip_prefix("minecraft:")
                    .unwrap_or(existing_be.resource_location());
                let id_matches = block_entity_data
                    .nbt
                    .get_string("id")
                    .is_none_or(|id| id.strip_prefix("minecraft:").unwrap_or(id) == expected_id);
                if id_matches
                    && (!matches!(
                        existing_be.resource_location(),
                        CommandBlockEntity::ID
                            | SignBlockEntity::ID
                            | HangingSignBlockEntity::ID
                            | MobSpawnerBlockEntity::ID
                            | TrialSpawnerBlockEntity::ID
                    ) || player.can_use_game_master_blocks())
                {
                    let mut nbt = NbtCompound::new();
                    existing_be.write_internal(&mut nbt);
                    for (k, v) in &block_entity_data.nbt.child_tags {
                        if !matches!(k.as_ref(), "x" | "y" | "z" | "id") {
                            nbt.child_tags.insert(k.clone(), v.clone());
                        }
                    }
                    if let Some(reloaded) = block_entity_from_nbt(&nbt)
                        && placed_state().is_some()
                        && world
                            .get_live_block_entity(&final_block_pos)
                            .is_some_and(|live| Arc::ptr_eq(&live, &existing_be))
                    {
                        world.add_block_entity(reloaded);
                    }
                }
            }
            if let Some(block_entity) = world.get_block_entity(&final_block_pos)
                && placed_state().is_some()
            {
                block_entity.apply_item_components(held_stack);
                if let Some(command) = block_entity.as_any().downcast_ref::<CommandBlockEntity>() {
                    CommandBlock::set_placed_by(&world, placed_block, command, data.is_some());
                }
                block_entity.set_changed(&world);
            }
        }

        if let Some(current) = placed_state() {
            self.player_placed(
                &world,
                placed_block,
                current,
                &final_block_pos,
                face,
                player,
            );

            player.trigger_advancement(AdvancementTrigger::PlacedBlock {
                block_id: format!("minecraft:{}", placed_block.name),
            });
        }

        world.emit_game_event_with_context(
            GameEvent::BlockPlace.name(),
            final_block_pos.to_centered_f64(),
            &GameEventContext::new(
                Some(player.as_ref()),
                Some(world.get_block_state(&final_block_pos)),
            ),
        );
        let commit = PlacementCommit {
            primary: (final_block_pos, new_state),
            companion: companion.map(|(pos, _, state)| (pos, state)),
        };
        if source.is_none() {
            states.refresh_after_placement(&world, clicked_block_pos, face, commit);
        }
        Ok(Some(commit))
    }
}

#[cfg(test)]
mod obstruction_tests {
    use super::non_living_type_blocks_building;
    use pumpkin_data::entity::EntityType;

    /// Non-living vanilla entities with `blocksBuilding`: end crystal, falling block, TNT,
    /// minecarts and boats.
    fn vanilla_blocks_building(name: &str) -> bool {
        matches!(name, "end_crystal" | "falling_block" | "tnt" | "minecart")
            || name.ends_with("_minecart")
            || name.ends_with("_boat")
            || name.ends_with("_raft")
    }

    #[test]
    fn non_living_entities_block_placement_like_vanilla() {
        let mut mismatches = Vec::new();
        for entity_type in EntityType::ALL {
            if !entity_type.attributes.is_empty() {
                // Living entities always block, which the caller checks first.
                continue;
            }
            let expected = vanilla_blocks_building(entity_type.resource_name);
            if non_living_type_blocks_building(entity_type) != expected {
                mismatches.push(format!(
                    "{}: expected {expected}",
                    entity_type.resource_name
                ));
            }
        }
        assert!(mismatches.is_empty(), "{mismatches:#?}");
    }
}

#[cfg(test)]
mod replacement_tests {
    use super::can_replace_with_other_block;
    use pumpkin_data::{
        Block, BlockState,
        block_properties::{GlowLichenLikeProperties, SnowLikeProperties},
    };

    #[test]
    fn sculk_vein_can_be_replaced_when_dry_or_waterlogged() {
        let block = &Block::SCULK_VEIN;
        for waterlogged in [false, true] {
            let mut properties = GlowLichenLikeProperties::default(block);
            properties.down = true;
            properties.waterlogged = waterlogged;
            let state = BlockState::from_id(properties.to_state_id(block));
            assert!(!state.replaceable());
            assert!(can_replace_with_other_block(block, state));
        }
    }

    #[test]
    fn only_single_layer_snow_can_be_replaced() {
        let block = &Block::SNOW;
        for (layers, expected) in [(1, true), (2, false), (8, false)] {
            let mut properties = SnowLikeProperties::default(block);
            properties.layers = layers;
            let state = BlockState::from_id(properties.to_state_id(block));
            assert!(state.replaceable());
            assert_eq!(can_replace_with_other_block(block, state), expected);
        }
    }

    #[test]
    fn other_blocks_keep_their_replacement_flags() {
        for (block, expected) in [
            (&Block::AIR, true),
            (&Block::WATER, true),
            (&Block::SHORT_GRASS, true),
            (&Block::GLOW_LICHEN, true),
            (&Block::RESIN_CLUMP, true),
            (&Block::STONE, false),
            (&Block::OAK_SLAB, false),
        ] {
            assert_eq!(
                can_replace_with_other_block(block, block.default_state),
                expected
            );
        }
    }
}
