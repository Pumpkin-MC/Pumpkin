use std::sync::Arc;

use crate::block::entities::sign::{SignEntityRef, Text, display_line};
use crate::block::{
    BlockPlaceContext, PathComputationType, blocks::vine::get_nearest_looking_directions,
};
use crate::command::CommandSender;
use crate::command::context::command_source::CommandSource;
use crate::world::game_event::GameEventContext;
use bytes::Bytes;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::BlockId;
use pumpkin_data::BlockStateId;
use pumpkin_data::FacingExt;
use pumpkin_data::HorizontalFacingExt;
use pumpkin_data::Property;
use pumpkin_data::PropertyKey;
use pumpkin_data::block_properties::{
    Axis, HangingSignProperties, HorizontalFacing, OakWallSignProperties, SignProperties,
};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::translation;
use pumpkin_data::{BlockState, game_event::GameEvent};
use pumpkin_inventory::screen_handler::InventoryPlayer;
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_nbt::serializer::{NbtWriteHelper, NbtWriteHelperJava};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::IdOr;
use pumpkin_protocol::java::client::dialog::DialogNBT;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{atan2, degrees_difference_abs, position::BlockPos};
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::click::{ClickEvent, ClickPayload};
use pumpkin_util::text::color::NamedColor;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockAccessor;

use crate::block::BlockBehaviour;
use crate::block::CanPlaceAtArgs;
use crate::block::GetStateForNeighborUpdateArgs;
use crate::block::NormalUseArgs;
use crate::block::OnPlaceArgs;
use crate::block::PlayerPlacedArgs;
use crate::block::UseWithItemArgs;
use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::registry::SignApplicator;
use crate::world::World;
use pumpkin_protocol::java::client::play::CPlayShowDialog;

#[pumpkin_block_from_tag("minecraft:all_signs")]
pub struct SignBlock;

/// Whether `block` is of the sign class that `kind` lists. Vanilla goes by the block's class
/// here, which no data pack changes.
fn is_sign_kind(block: &Block, kind: &tag::Tag) -> bool {
    kind.built_in_ids().contains(&block.id.as_u16())
}

fn wall_facing(state: BlockStateId) -> BlockDirection {
    OakWallSignProperties::from_state_id(state)
        .facing
        .to_block_direction()
}

fn support_direction(block: &Block, state: BlockStateId) -> Option<BlockDirection> {
    if is_sign_kind(block, &tag::Block::MINECRAFT_STANDING_SIGNS) {
        Some(BlockDirection::Down)
    } else if is_sign_kind(block, &tag::Block::MINECRAFT_CEILING_HANGING_SIGNS) {
        Some(BlockDirection::Up)
    } else if is_sign_kind(block, &tag::Block::MINECRAFT_WALL_SIGNS) {
        Some(wall_facing(state).opposite())
    } else {
        // Wall hanging signs only require support during placement.
        None
    }
}

fn supported(world: &dyn BlockAccessor, pos: &BlockPos, direction: BlockDirection) -> bool {
    supports_sign(
        world.get_block_state(&pos.offset(direction.to_offset())),
        direction,
    )
}

fn supports_sign(state: &BlockState, direction: BlockDirection) -> bool {
    if direction == BlockDirection::Up {
        state.is_center_solid(BlockDirection::Down)
    } else {
        state.is_solid()
    }
}

/// The axis `state` faces along; none for a block without a facing, which a data pack can add to
/// the sign tags.
fn facing_axis(state: &BlockState) -> Option<Axis> {
    match state
        .id
        .to_block()
        .get_property(state.id, PropertyKey::Facing)?
    {
        Property::Facing(facing) => Some(facing.to_block_direction().to_axis()),
        _ => None,
    }
}

fn can_attach_wall_hanging(
    world: &dyn BlockAccessor,
    pos: &BlockPos,
    facing: BlockDirection,
) -> bool {
    [facing.rotate_clockwise(), facing.rotate_counter_clockwise()]
        .into_iter()
        .any(|side| {
            let (block, state) = world.get_block_and_state(&pos.offset(side.to_offset()));
            if block.has_tag(&tag::Block::MINECRAFT_WALL_HANGING_SIGNS) {
                facing_axis(state) == Some(facing.to_axis())
            } else {
                state.is_side_solid(side.opposite())
            }
        })
}

const fn facing_segment(facing: HorizontalFacing) -> u8 {
    match facing {
        HorizontalFacing::South => 0,
        HorizontalFacing::West => 4,
        HorizontalFacing::North => 8,
        HorizontalFacing::East => 12,
    }
}

fn ceiling_state(
    above: &BlockState,
    player: &Player,
    rotation: u8,
    waterlogged: bool,
) -> HangingSignProperties {
    let entity = player.get_entity();
    let cardinal = (facing_segment(entity.get_horizontal_facing()) + 8) & 15;
    let block = above.id.to_block();
    let aligned = block.has_tag(&tag::Block::MINECRAFT_ALL_HANGING_SIGNS)
        && facing_axis(above).map_or_else(
            || {
                matches!(
                    block.get_property(above.id, PropertyKey::Rotation),
                    Some(Property::Rotation(rotation)) if rotation % 8 == cardinal % 8
                )
            },
            |axis| {
                axis == entity
                    .get_horizontal_facing()
                    .to_block_direction()
                    .to_axis()
            },
        );
    let attached =
        entity.is_sneaking() || (!aligned && !above.is_collision_face_full(BlockDirection::Down));
    HangingSignProperties {
        rotation: if attached { rotation } else { cardinal },
        attached,
        waterlogged,
    }
}

fn placement(
    world: &dyn BlockAccessor,
    pos: &BlockPos,
    block: &Block,
    player: &Player,
    context: &BlockPlaceContext,
    waterlogged: bool,
) -> Option<BlockStateId> {
    let hanging = is_sign_kind(block, &tag::Block::MINECRAFT_ALL_HANGING_SIGNS);
    let attachment = if hanging {
        BlockDirection::Up
    } else {
        BlockDirection::Down
    };
    let directions =
        get_nearest_looking_directions(player, *pos == context.clicked_pos, context.clicked_face);
    // StandingAndWallBlockItem reuses the first viable wall state at every horizontal slot.
    let wall = directions.iter().find_map(|&direction| {
        let facing = direction.opposite().to_horizontal_facing()?;
        if hanging {
            if direction.to_axis() == context.clicked_face.to_axis()
                || !can_attach_wall_hanging(world, pos, direction.opposite())
            {
                return None;
            }
        } else if !supported(world, pos, direction) {
            return None;
        }
        let variants = if hanging {
            &tag::Block::MINECRAFT_WALL_HANGING_SIGNS
        } else {
            &tag::Block::MINECRAFT_WALL_SIGNS
        };
        let variant = variants
            .built_in_ids()
            .iter()
            .filter_map(|&id| BlockId::new(id))
            .map(BlockId::to_block)
            .find(|variant| variant.item_id == block.item_id)?;
        Some(
            OakWallSignProperties {
                facing,
                waterlogged,
            }
            .to_state_id(variant),
        )
    });
    for direction in directions {
        if direction == attachment {
            if supported(world, pos, attachment) {
                let rotation = player.get_entity().get_flipped_rotation_16();
                return Some(if hanging {
                    ceiling_state(
                        world.get_block_state(&pos.up()),
                        player,
                        rotation,
                        waterlogged,
                    )
                    .to_state_id(block)
                } else {
                    SignProperties {
                        rotation,
                        waterlogged,
                    }
                    .to_state_id(block)
                });
            }
        } else if direction.is_horizontal() && wall.is_some() {
            return wall;
        }
    }
    None
}

fn still_supported(world: &World, pos: &BlockPos, direction: BlockDirection) -> bool {
    let support = pos.offset(direction.to_offset());
    // An unloaded neighbor is not evidence that the support was removed.
    world.is_in_build_limit(support)
        && world
            .get_block_state_if_loaded(&support)
            .is_none_or(|state| supports_sign(state, direction))
}

impl BlockBehaviour for SignBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        placement(
            args.world,
            args.position,
            args.block,
            args.player,
            args.place_context,
            args.replacing.water_source(),
        )
        .unwrap_or(BlockStateId::AIR)
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && let Some(sign) = SignEntityRef::from_block_entity(&*block_entity)
        {
            args.world.update_block_entity(&block_entity);
            if !sign.is_waxed()
                && has_editable_text(sign.front_text(), args.player.is_text_filtering_enabled())
            {
                args.player.open_sign_editor(*args.position, true);
            }
        }
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        if let (Some(player), Some(context)) = (args.player, args.place_context) {
            return placement(
                args.block_accessor,
                args.position,
                args.block,
                player,
                context,
                false,
            )
            .is_some();
        }
        support_direction(args.block, args.state.id).is_none_or(|dir| {
            args.world.map_or_else(
                || supported(args.block_accessor, args.position, dir),
                |world| still_supported(world, args.position, dir),
            )
        })
    }

    fn is_pathfindable(&self, state: &BlockState, computation_type: PathComputationType) -> bool {
        !is_sign_kind(
            state.id.to_block(),
            &tag::Block::MINECRAFT_WALL_HANGING_SIGNS,
        ) && match computation_type {
            PathComputationType::Water => state.id.is_waterlogged(),
            PathComputationType::Air | PathComputationType::Land => true,
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if support_direction(args.block, args.state_id) == Some(args.direction)
            && !still_supported(args.world, args.position, args.direction)
        {
            return BlockStateId::AIR;
        }
        if args.state_id.is_waterlogged() {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let Some(block_entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(sign_entity) = SignEntityRef::from_block_entity(&*block_entity) else {
            return BlockActionResult::Pass;
        };

        let is_front_text =
            is_facing_front_text(args.world, args.position, args.block, args.player);
        let text = sign_entity.get_text(is_front_text);

        let executed_click_command = execute_click_commands_if_present(
            args.world,
            args.player,
            args.position,
            text,
            sign_entity.allow_op_features(),
        );

        if sign_entity.is_waxed() {
            let is_hanging = is_sign_kind(args.block, &tag::Block::MINECRAFT_ALL_HANGING_SIGNS);
            let sound = if is_hanging {
                pumpkin_data::sound::Sound::BlockHangingSignWaxedInteractFail
            } else {
                pumpkin_data::sound::Sound::BlockSignWaxedInteractFail
            };
            args.world.play_block_sound(
                sound,
                pumpkin_data::sound::SoundCategory::Blocks,
                *args.position,
            );
            BlockActionResult::SuccessServer
        } else if executed_click_command {
            BlockActionResult::SuccessServer
        } else if !sign_entity.other_player_is_editing(args.world, args.player)
            && args.player.may_build()
            && has_editable_text(text, args.player.is_text_filtering_enabled())
        {
            args.player.open_sign_editor(*args.position, is_front_text);
            BlockActionResult::SuccessServer
        } else {
            BlockActionResult::Pass
        }
    }

    /// Handles use with an item on the sign block.
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let Some(block_entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::Pass;
        };
        let Some(sign_entity) = SignEntityRef::from_block_entity(&*block_entity) else {
            return BlockActionResult::Pass;
        };

        if tag::Item::MINECRAFT_HANGING_SIGNS
            .built_in_ids()
            .contains(&args.item_stack.item.id)
            && ((is_sign_kind(args.block, &tag::Block::MINECRAFT_CEILING_HANGING_SIGNS)
                && *args.hit.face == BlockDirection::Down)
                || (is_sign_kind(args.block, &tag::Block::MINECRAFT_WALL_HANGING_SIGNS)
                    && args.hit.face.to_axis()
                        != wall_facing(args.world.get_block_state_id(args.position)).to_axis()))
        {
            let front = is_facing_front_text(args.world, args.position, args.block, args.player);
            if !sign_entity.is_waxed()
                || !sign_entity
                    .get_text(front)
                    .has_any_click_commands(args.player.is_text_filtering_enabled())
            {
                return BlockActionResult::Pass;
            }
        }

        if args.player.may_build()
            && let Some(applicator) = args
                .server
                .item_registry
                .sign_applicator(args.item_stack.item)
            && !sign_entity.is_waxed()
            && !sign_entity.other_player_is_editing(args.world, args.player)
        {
            let is_front_text =
                is_facing_front_text(args.world, args.position, args.block, args.player);
            let text = sign_entity.get_text(is_front_text);

            let result = match applicator {
                SignApplicator::Wax(item) => item.apply_to_sign(&args, &block_entity, &sign_entity),
                SignApplicator::Glow(item) => item.apply_to_sign(&args, &block_entity, text),
                SignApplicator::Ink(item) => item.apply_to_sign(&args, &block_entity, text),
                SignApplicator::Dye(item) => item.apply_to_sign(&args, &block_entity, text),
            };

            if result == BlockActionResult::Success {
                execute_click_commands_if_present(
                    args.world,
                    args.player,
                    args.position,
                    text,
                    sign_entity.allow_op_features(),
                );
                if matches!(applicator, SignApplicator::Glow(_)) {
                    args.player.trigger_advancement(
                        crate::entity::player::advancement::trigger::AdvancementTrigger::GlowedSign,
                    );
                }
                crate::item::record_item_use(args.player, args.item_stack.item);
                args.world.emit_game_event_with_context(
                    GameEvent::BlockChange.name(),
                    args.position.to_centered_f64(),
                    &GameEventContext::new(
                        Some(args.player.as_ref()),
                        Some(args.world.get_block_state(args.position)),
                    ),
                );
                if !args.player.has_infinite_materials() {
                    args.item_stack.decrement(1);
                }
                return BlockActionResult::Success;
            }
        }

        BlockActionResult::PassToDefaultBlockAction
    }
}

/// Checks whether all messages on the given sign text face are plain text or empty.
fn has_editable_text(text: &Text, filter: bool) -> bool {
    text.get_messages(filter).iter().all(|line| {
        serde_json::from_str::<TextComponent>(line).map_or_else(
            |_| {
                let tag = pumpkin_data::data_component_impl::write_sign_line(line);
                let root = match &tag {
                    NbtTag::List(parts) => parts.first().unwrap_or(&tag),
                    _ => &tag,
                };
                matches!(root, NbtTag::String(_))
                    || root
                        .extract_compound()
                        .is_some_and(|data| data.get_string("text").is_some())
            },
            |component| {
                matches!(
                    *component.0.content,
                    pumpkin_util::text::TextContent::Text { .. }
                )
            },
        )
    })
}

/// Serializes a custom click action payload the same way the client sends it.
fn click_payload_bytes(payload: &ClickPayload) -> Bytes {
    let tag = payload.to_nbt();
    let mut bytes = Vec::new();
    let mut writer = NbtWriteHelperJava::new(&mut bytes);
    if writer.write_u8(tag.get_type_id()).is_ok() {
        let _ = tag.serialize_data(&mut writer);
    }
    bytes.into()
}

fn show_dialog(server: &crate::server::Server, player: &Player, dialog: &ClickPayload) {
    if let Some(name) = dialog.0.as_str() {
        if let Some(id) = server
            .datapack_manager
            .get_dynamic_registry_raw_id("minecraft:dialog", name)
            .and_then(|id| u16::try_from(id).ok())
        {
            player.try_send_client_packet(&CPlayShowDialog::new(IdOr::Id(id)));
        }
        return;
    }
    if let NbtTag::Compound(compound) = dialog.to_nbt()
        && !compound.is_empty()
    {
        let packet = CPlayShowDialog::new(IdOr::Value(DialogNBT::from_nbt(&compound)));
        player.try_send_client_packet(&packet);
    }
}

/// Runs a custom click action through the same plugin event used by the client packet.
fn fire_custom_click_action(
    server: &Arc<crate::server::Server>,
    player: &Arc<Player>,
    id: &str,
    payload: Option<&ClickPayload>,
) {
    let payload = payload.map(click_payload_bytes);
    let event =
        crate::plugin::api::events::dialog::dialog_click_action::DialogClickActionEvent::new(
            player.clone(),
            id.to_string(),
            payload,
        );
    server.plugin_manager.fire_blocking(server, event);
}

/// Executes any click events defined in the sign's text messages.
fn execute_click_commands_if_present(
    world: &Arc<World>,
    player: &Arc<Player>,
    position: &BlockPos,
    text: &Text,
    allow_op_features: bool,
) -> bool {
    let Some(server) = world.server.upgrade() else {
        return false;
    };

    let messages = text.get_messages(player.is_text_filtering_enabled());
    let mut has_click_command = false;
    for message in &messages {
        let component = display_line(message);
        let Some(click_event) = component.0.style.click_event else {
            continue;
        };
        if !matches!(
            &click_event,
            ClickEvent::RunCommand { .. }
                | ClickEvent::ShowDialog { .. }
                | ClickEvent::Custom { .. }
        ) {
            continue;
        }
        has_click_command = true;

        // Recognizing the action is only used to decide whether the disabled overlay
        // applies. The action runs only when the sign allows op features.
        if !allow_op_features {
            continue;
        }

        match click_event {
            ClickEvent::RunCommand { command } => {
                let source = CommandSource::new(
                    CommandSender::Dummy,
                    world.clone(),
                    Some(player.clone()),
                    position.to_centered_f64(),
                    Vector2::new(0.0, 0.0),
                    player.gameprofile.name.clone(),
                    player.get_display_name(),
                    server.clone(),
                );
                let command = command.strip_prefix('/').unwrap_or(command.as_ref());
                let dispatcher = server.command_dispatcher.load();
                dispatcher.handle_command(&source, command);
            }
            ClickEvent::ShowDialog { dialog } => show_dialog(&server, player, &dialog),
            ClickEvent::Custom { id, payload } => {
                fire_custom_click_action(&server, player, &id, payload.as_ref());
            }
            _ => {}
        }
    }

    if !allow_op_features && has_click_command {
        player.send_system_message_raw(
            &TextComponent::translate(translation::java::SIGN_CLICK_ACTIONS_DISABLED, [])
                .color_named(NamedColor::Red),
            true,
        );
    }

    has_click_command
}

fn is_facing_front_text(
    world: &World,
    location: &BlockPos,
    block: &Block,
    player: &Player,
) -> bool {
    facing_front(
        world.get_block_state_id(location),
        block,
        player.position() - location.0.to_f64(),
    )
}

fn facing_front(state: BlockStateId, block: &Block, relative: Vector3<f64>) -> bool {
    let segment = if is_sign_kind(block, &tag::Block::MINECRAFT_STANDING_SIGNS) {
        SignProperties::from_state_id(state).rotation
    } else if is_sign_kind(block, &tag::Block::MINECRAFT_CEILING_HANGING_SIGNS) {
        HangingSignProperties::from_state_id(state).rotation
    } else {
        facing_segment(OakWallSignProperties::from_state_id(state).facing)
    };
    let center = if is_sign_kind(block, &tag::Block::MINECRAFT_WALL_SIGNS)
        && let Some(shape) = state.to_state().get_block_outline_shapes().next()
    {
        shape.get_center()
    } else {
        Vector3::new(0.5, 0.5, 0.5)
    };
    let delta = relative - center;
    let yaw = (atan2(delta.z, delta.x) * 180.0 / f64::from(std::f32::consts::PI)) as f32 - 90.0;
    degrees_difference_abs(f32::from(segment) * (360.0 / 16.0), yaw) <= 90.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::test_support::TestServer;
    use pumpkin_data::{
        data_component_impl::BlockEntityDataImpl, dimension::Dimension, item::Item,
        item_stack::ItemStack, loaded_tags::ResolvedTag,
    };
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::collections::{BTreeMap, HashMap};

    /// The built-in block tags, with those that list sign classes emptied.
    fn sign_tags_emptied() -> HashMap<tag::RegistryKey, BTreeMap<String, ResolvedTag>> {
        let emptied = [
            tag::Block::MINECRAFT_ALL_HANGING_SIGNS.name(),
            tag::Block::MINECRAFT_CEILING_HANGING_SIGNS.name(),
            tag::Block::MINECRAFT_STANDING_SIGNS.name(),
            tag::Block::MINECRAFT_WALL_SIGNS.name(),
        ];
        let tags = tag::get_latest_map(tag::RegistryKey::Block)
            .values()
            .map(|block_tag| {
                let resolved = if emptied.contains(&block_tag.name()) {
                    ResolvedTag::default()
                } else {
                    ResolvedTag {
                        values: block_tag.values().iter().map(str::to_owned).collect(),
                        ids: block_tag.built_in_ids().to_vec(),
                    }
                };
                (block_tag.name().to_owned(), resolved)
            })
            .collect();
        HashMap::from([(tag::RegistryKey::Block, tags)])
    }

    /// Puts the built-in tags back in use, also when a test fails.
    struct BuiltInTagsOnDrop;

    impl Drop for BuiltInTagsOnDrop {
        fn drop(&mut self) {
            pumpkin_data::loaded_tags::load(HashMap::new());
        }
    }

    /// Where a standing, a ceiling hanging and a wall sign hold on.
    fn support_directions() -> [Option<BlockDirection>; 3] {
        [
            &Block::OAK_SIGN,
            &Block::OAK_HANGING_SIGN,
            &Block::OAK_WALL_SIGN,
        ]
        .map(|sign| support_direction(sign, sign.default_state.id))
    }

    #[tokio::test]
    async fn hanging_sign_placement_and_support() -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Builder")?;
        let pos = BlockPos::new(38, 64, 38);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(2, 2));
        player
            .get_entity()
            .set_pos(pos.to_centered_f64().add_raw(0.0, 0.0, 2.0));
        player.get_entity().set_rotation(30.0, -50.0);
        let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
        nbt.put_string("id", "minecraft:hanging_sign".into());
        nbt.put_bool("allow_op_features", true);
        let mut item = ItemStack::new(1, &Item::BAMBOO_HANGING_SIGN);
        item.set_data_component(BlockEntityDataImpl { nbt });
        let place = |clicked_pos, clicked_face| {
            server
                .block_registry
                .place_block(
                    &player,
                    &Block::BAMBOO_HANGING_SIGN,
                    &server,
                    &BlockPlaceContext {
                        clicked_pos,
                        clicked_face,
                        cursor_pos: Vector3::new(0.5, 0.5, 0.5),
                    },
                    &item,
                )
                .unwrap()
                .map(|(_, state)| state)
        };
        let set = |location: &BlockPos, block: &Block| {
            world.set_block_state(location, block.default_state.id, BlockFlags::NOTIFY_ALL)
        };
        for (support, sneak, attached) in [
            (&Block::STONE, false, false),
            (&Block::STONE, true, true),
            (&Block::OAK_FENCE, false, true),
            (&Block::IRON_CHAIN, false, true),
            (&Block::OAK_HANGING_SIGN, false, false),
            (&Block::OAK_WALL_HANGING_SIGN, false, false),
        ] {
            player.get_entity().set_sneaking(sneak);
            set(&pos.up(), support);
            set(&pos, &Block::WATER);
            let state = place(pos.up(), BlockDirection::Down)
                .ok_or_else(|| format!("No placement below {}", support.name))?;
            assert_eq!(state.to_block(), &Block::BAMBOO_HANGING_SIGN);
            let props = HangingSignProperties::from_state_id(state);
            assert!(props.waterlogged);
            assert_eq!(props.attached, attached, "{}", support.name);
            assert_eq!(props.rotation, if attached { 9 } else { 8 });
            let live = world.get_block_entity(&pos).ok_or("missing sign")?;
            let sign = SignEntityRef::from_block_entity(&*live).ok_or("wrong sign")?;
            assert!(!sign.allow_op_features());
            set(&pos.up(), &Block::AIR);
            assert_ne!(world.get_block(&pos), &Block::BAMBOO_HANGING_SIGN);
        }
        set(&pos.east(), &Block::OAK_FENCE);
        assert!(place(pos.east(), BlockDirection::West).is_none());
        set(&pos.east(), &Block::OAK_WALL_HANGING_SIGN);
        let state = place(pos.east(), BlockDirection::West).ok_or("wall chain")?;
        assert_eq!(state.to_block(), &Block::BAMBOO_WALL_HANGING_SIGN);
        assert_eq!(wall_facing(state), BlockDirection::North);
        set(&pos.east(), &Block::AIR);
        assert_eq!(world.get_block_state_id(&pos), state);

        set(&pos, &Block::AIR);
        let north = pos.add(0, 0, -1);
        set(&north, &Block::STONE);
        player.get_entity().set_rotation(180.0, 0.0);
        let state = place(north, BlockDirection::South).ok_or("cardinal wall sign")?;
        assert_eq!(wall_facing(state), BlockDirection::East);

        // Emptying the sign tags changes no sign's class: it still hangs from its support.
        // The tags are shared by the process. nextest runs each test in its own; elsewhere a
        // server started by another test may put the built-in tags back early.
        set(&north, &Block::AIR);
        set(&pos, &Block::AIR);
        set(&pos.up(), &Block::STONE);
        let built_in_tags = BuiltInTagsOnDrop;
        pumpkin_data::loaded_tags::load(sign_tags_emptied());
        let placed = place(pos.up(), BlockDirection::Down);
        set(&pos.up(), &Block::AIR);
        let left = world.get_block(&pos);
        let supports = support_directions();
        drop(built_in_tags);
        assert_eq!(
            placed.map(BlockStateId::to_block),
            Some(&Block::BAMBOO_HANGING_SIGN)
        );
        assert_ne!(left, &Block::BAMBOO_HANGING_SIGN);
        assert_eq!(
            supports,
            [
                Some(BlockDirection::Down),
                Some(BlockDirection::Up),
                Some(BlockDirection::South),
            ]
        );
        Ok(())
    }

    #[test]
    fn unresolved_child_keeps_literal_root_editable_and_visible() {
        let score = r#"{"score":{"name":"p","objective":"o"}}"#;
        let line = format!(r#"{{"text":"hello","extra":[{score}]}}"#);
        let text = Text::default();
        text.set_message(0, line.into(), None);
        assert!(text.has_message(false));
        assert!(has_editable_text(&text, false));
        text.set_message(0, score.into(), None);
        assert!(!text.has_message(false));
        assert!(!has_editable_text(&text, false));
    }

    #[test]
    fn wall_sign_side_uses_board_center() {
        let state = Block::OAK_WALL_SIGN.default_state.id;
        assert!(facing_front(
            state,
            state.to_block(),
            Vector3::new(0.5, 0.5, 0.8)
        ));
        assert!(!facing_front(
            state,
            state.to_block(),
            Vector3::new(0.5, 0.5, 0.98)
        ));
    }
}
