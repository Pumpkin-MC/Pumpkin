use std::sync::Arc;
use std::sync::atomic::Ordering;

use pumpkin_data::block_properties::{SnowLikeProperties, WaterLikeProperties};
use pumpkin_data::data_component_impl::{
    BlockEntityDataImpl, BlockStateImpl, CanPlaceOnImpl, ContainerImpl, ContainerLootImpl,
};
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId, translation};

use pumpkin_util::GameMode;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::text::{TextComponent, color::NamedColor};
use pumpkin_world::world::BlockFlags;

use crate::block::blocks::command::CommandBlock;
use crate::block::entities::{
    block_entity_path, command_block::CommandBlockEntity, hanging_sign::HangingSignBlockEntity,
    mob_spawner::MobSpawnerBlockEntity, sign::SignBlockEntity,
    trial_spawner::TrialSpawnerBlockEntity,
};
use crate::block::registry::BlockRegistry;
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
    pub(super) fn place_block_with_item_data(
        world: &Arc<World>,
        position: &BlockPos,
        state: BlockStateId,
        expected: BlockStateId,
        stack: Option<&ItemStack>,
        game_master: bool,
    ) -> bool {
        let Some(placement) =
            world.place_block_state_if(position, state, BlockFlags::NOTIFY_ALL, |current| {
                current == expected && current != state
            })
        else {
            return false;
        };
        world.play_bedrock_level_sound(
            "place",
            &position.to_centered_f64(),
            BlockState::to_be_network_id(state) as i32,
        );
        if let (Some(mut entity), Some(stack)) = (placement.entity, stack)
            && world.is_registered_block_entity(&entity)
        {
            let mut replaced = false;
            if let Some(data) =
                stack.get_data_component::<pumpkin_data::data_component_impl::BlockEntityDataImpl>()
                && let Some(expected) = block_entity_path(entity.resource_location())
            {
                let id_matches = data
                    .nbt
                    .get_string("id")
                    .is_none_or(|id| block_entity_path(id) == Some(expected));
                if id_matches
                    && (game_master
                        || !matches!(
                            entity.resource_location(),
                            CommandBlockEntity::ID
                                | SignBlockEntity::ID
                                | HangingSignBlockEntity::ID
                                | MobSpawnerBlockEntity::ID
                                | TrialSpawnerBlockEntity::ID
                        ))
                {
                    let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
                    entity.write_internal(&mut nbt);
                    for (key, value) in &data.nbt.child_tags {
                        if !matches!(key.as_ref(), "x" | "y" | "z" | "id") {
                            nbt.child_tags.insert(key.clone(), value.clone());
                        }
                    }
                    if let Some(reloaded) = crate::block::entities::block_entity_from_nbt(&nbt) {
                        if !world.replace_block_entity_before_updates(&entity, reloaded.clone()) {
                            return true;
                        }
                        entity = reloaded;
                        replaced = true;
                    }
                }
            }
            if world.is_registered_block_entity(&entity) {
                entity.apply_item_components(stack);
                if let Some(command) = entity.as_any().downcast_ref::<CommandBlockEntity>() {
                    CommandBlock::set_placed_by(
                        world,
                        state.to_block(),
                        command,
                        stack.get_data_component::<BlockEntityDataImpl>().is_some(),
                    );
                }
                entity.set_changed(world);
                // The initial snapshot predates item components. Pots already sync in set_changed.
                let pot = state.to_block() == &Block::DECORATED_POT;
                let contents = stack
                    .get_data_component::<ContainerImpl>()
                    .is_some_and(|container| !container.items.is_empty())
                    || (stack.get_data_component::<ContainerLootImpl>().is_some()
                        && entity.has_loot_table());
                if contents && !pot {
                    world.sync_block_entity(&entity);
                }
                if replaced || pot || contents {
                    world.notify_input_comparators(position, Some(&entity));
                }
            }
        }
        true
    }

    /// Mirrors vanilla `BlockPlaceContext`: where the placed block would go, or `None` when `canPlace()` is false.
    pub fn placement_target(
        &self,
        world: &World,
        player: &Player,
        placed_block: &Block,
        place_context: &BlockPlaceContext,
    ) -> Option<(BlockPos, BlockDirection, BlockIsReplacing)> {
        self.placement_target_with_state(world, player, placed_block, place_context)
            .map(|(pos, face, replacing, _)| (pos, face, replacing))
    }

    fn placement_target_with_state(
        &self,
        world: &World,
        player: &Player,
        placed_block: &Block,
        place_context: &BlockPlaceContext,
    ) -> Option<(BlockPos, BlockDirection, BlockIsReplacing, BlockStateId)> {
        let clicked_block_pos = place_context.clicked_pos;
        let face = place_context.clicked_face;
        let (clicked_block, clicked_block_state) = world.get_block_and_state(&clicked_block_pos);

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
        let (previous_block, previous_block_state) = world.get_block_and_state(&block_pos);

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

    #[expect(clippy::too_many_lines)]
    pub fn place_block(
        &self,
        player: &Arc<Player>,
        placed_block: &'static Block,
        server: &Arc<Server>,
        place_context: &BlockPlaceContext,
        held_stack: &ItemStack,
    ) -> Result<Option<(BlockPos, BlockStateId)>, BlockPlacingError> {
        let entity = &player.get_entity();
        let location = place_context.clicked_pos;
        let face = place_context.clicked_face;
        let clicked_block_pos = BlockPos(location.0);
        let world = entity.world.load_full();
        let clicked_block = world.get_block(&clicked_block_pos);

        match player.gamemode.load() {
            GameMode::Spectator => {
                return Err(BlockPlacingError::InvalidGamemode);
            }
            GameMode::Adventure => {
                let can_place = held_stack
                    .get_data_component::<CanPlaceOnImpl>()
                    .is_some_and(|comp| comp.matches_block(clicked_block));
                if !can_place {
                    return Err(BlockPlacingError::InvalidGamemode);
                }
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
            self.placement_target_with_state(&world, player, placed_block, place_context)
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

        // A placement callback may have replaced the validated target, even with the same block.
        if !Self::place_block_with_item_data(
            &world,
            &final_block_pos,
            new_state,
            expected,
            (!held_stack.is_empty()).then_some(held_stack),
            player.can_use_game_master_blocks(),
        ) {
            return Ok(None);
        }

        self.player_placed(
            &world,
            placed_block,
            new_state,
            &final_block_pos,
            face,
            player,
        );

        player.trigger_advancement(AdvancementTrigger::PlacedBlock {
            block_id: format!("minecraft:{}", placed_block.name),
        });

        world.emit_game_event_with_context(
            GameEvent::BlockPlace.name(),
            final_block_pos.to_centered_f64(),
            &GameEventContext::new(
                Some(player.as_ref()),
                Some(world.get_block_state(&final_block_pos)),
            ),
        );
        Ok(Some((final_block_pos, new_state)))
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
