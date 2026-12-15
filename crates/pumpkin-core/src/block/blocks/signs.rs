use std::sync::{Arc, Mutex};

use crate::block::entities::hanging_sign::HangingSignBlockEntity;
use crate::block::entities::sign::{SIGN_EDIT_RANGE_BUFFER, SignBlockEntity, SignEntityRef, Text};
use crate::command::CommandSender;
use crate::command::context::command_source::CommandSource;
use bytes::Bytes;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::BlockId;
use pumpkin_data::BlockStateId;
use pumpkin_data::HorizontalFacingExt;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::tag::Taggable;
use pumpkin_data::translation;
use pumpkin_inventory::screen_handler::InventoryPlayer;
use pumpkin_macros::pumpkin_block_from_tag;
use pumpkin_nbt::serializer::{NbtWriteHelper, NbtWriteHelperJava};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::IdOr;
use pumpkin_protocol::java::client::dialog::DialogNBT;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_util::text::click::{ClickEvent, ClickPayload};
use pumpkin_util::text::color::NamedColor;
use pumpkin_world::tick::TickPriority;
use tracing::debug;
use uuid::Uuid;

use crate::block::BlockBehaviour;
use crate::block::CanPlaceAtArgs;
use crate::block::GetStateForNeighborUpdateArgs;
use crate::block::NormalUseArgs;
use crate::block::OnPlaceArgs;
use crate::block::OnStateReplacedArgs;
use crate::block::PlacedArgs;
use crate::block::PlayerPlacedArgs;
use crate::block::UseWithItemArgs;
use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::item::items::dye::DyeItem;
use crate::item::items::glowing_ink_sac::GlowingInkSacItem;
use crate::item::items::honeycomb::HoneyCombItem;
use crate::item::items::ink_sac::InkSacItem;
use crate::world::World;
use pumpkin_protocol::java::client::play::{COpenSignEditor, CPlayShowDialog};

#[pumpkin_block_from_tag("minecraft:all_signs")]
pub struct SignBlock;

/// Helper struct to hold support detection results
struct SupportInfo {
    above_is_valid: bool,
    side_direction: Option<BlockDirection>,
}

/// Helper struct for sign placement configuration
struct SignPlacement {
    block_id: BlockId,
    facing: Option<pumpkin_data::block_properties::Facing>,
    rotation: Option<u8>,
    attached: bool,
    waterlogged: bool,
}

impl SignBlock {
    /// Checks if a block can provide support for a sign.
    fn is_valid_support(
        world: &World,
        pos: &BlockPos,
        direction: BlockDirection,
        is_hanging: bool,
    ) -> bool {
        let (block, state) = world.get_block_and_state(pos);

        // Plain signs test the legacy-solid flag, mirroring `isSolid` in
        // `StandingSignBlock::canSurvive` / `WallSignBlock::canSurvive`.
        if !is_hanging {
            return state.is_solid();
        }

        let is_permissive = block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_LEAVES)
            || block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_SIGNS);

        match direction {
            BlockDirection::Up => state.is_side_solid(BlockDirection::Down) || is_permissive,
            BlockDirection::Down => state.is_center_solid(BlockDirection::Up) || is_permissive,
            _ => state.is_side_solid(direction.opposite()) || is_permissive,
        }
    }

    /// Detects available support points around a position.
    fn detect_support(world: &World, position: &BlockPos, is_hanging: bool) -> SupportInfo {
        let (block_above, state_above) = world.get_block_and_state(&position.up());
        let above_is_valid = state_above.is_side_solid(BlockDirection::Down)
            || block_above.has_tag(&pumpkin_data::tag::Block::MINECRAFT_SIGNS)
            || block_above.has_tag(&pumpkin_data::tag::Block::MINECRAFT_LEAVES);

        let mut side_direction = None;
        for direction in BlockDirection::horizontal() {
            let pos = position.offset(direction.to_offset());
            if Self::is_valid_support(
                world,
                &pos,
                direction.opposite().to_block_direction(),
                is_hanging,
            ) {
                side_direction = Some(direction);
                break;
            }
        }

        SupportInfo {
            above_is_valid,
            side_direction: side_direction.map(|d| d.to_block_direction()),
        }
    }

    /// Determines the appropriate facing direction for a wall-hanging sign.
    fn calculate_wall_hanging_facing(
        wall_dir: BlockDirection,
        player_yaw: f32,
    ) -> pumpkin_data::block_properties::Facing {
        use pumpkin_data::block_properties::Facing;
        match wall_dir {
            BlockDirection::North | BlockDirection::South => {
                // Wall runs North-South, sign faces East or West
                if (player_yaw + 360.0) % 360.0 < 180.0 {
                    Facing::East
                } else {
                    Facing::West
                }
            }
            BlockDirection::East | BlockDirection::West => {
                // Wall runs East-West, sign faces North or South
                if (-270.0..=270.0).contains(&player_yaw) {
                    Facing::South
                } else {
                    Facing::North
                }
            }
            _ => wall_dir.opposite().to_facing(),
        }
    }

    /// Calculates rotation for wall-hanging signs.
    fn calculate_wall_hanging_rotation(
        wall_dir: BlockDirection,
        player_rot: u8,
        is_sneaking: bool,
    ) -> u8 {
        if is_sneaking {
            return player_rot;
        }

        match wall_dir {
            BlockDirection::North | BlockDirection::South => {
                // Snap to North-South axis (0 or 8)
                if (4..12).contains(&player_rot) { 8 } else { 0 }
            }
            BlockDirection::East | BlockDirection::West => {
                // Snap to East-West axis (4 or 12)
                if (2..10).contains(&player_rot) { 4 } else { 12 }
            }
            _ => player_rot,
        }
    }

    /// Determines the block variant and placement properties for a sign.
    fn determine_placement(args: &OnPlaceArgs, support: &SupportInfo) -> Option<SignPlacement> {
        let is_hanging = args.block.name.contains("hanging");
        let is_sneaking = args.player.get_entity().is_sneaking();

        // Select block variant
        let block_id = if is_hanging {
            Self::select_hanging_variant(args, support)?
        } else {
            Self::select_standing_variant(args, support)
        };

        let actual_block = Block::from_id(block_id);
        let is_wall_hanging = is_hanging && actual_block.name.contains("wall_hanging");

        // Calculate orientation
        let (facing, rotation, attached) = if is_wall_hanging {
            Self::calculate_wall_hanging_orientation(args, support, is_sneaking)
        } else if is_hanging {
            Self::calculate_ceiling_orientation(args, is_sneaking)
        } else if actual_block.name.contains("wall") {
            Self::calculate_wall_orientation(args)
        } else {
            Self::calculate_standing_orientation(args)
        };

        Some(SignPlacement {
            block_id,
            facing,
            rotation,
            attached,
            waterlogged: args.replacing.water_source(),
        })
    }

    /// Selects the appropriate hanging sign variant.
    fn select_hanging_variant(args: &OnPlaceArgs, support: &SupportInfo) -> Option<BlockId> {
        if args.direction == BlockDirection::Down && support.above_is_valid {
            Some(args.block.id) // Ceiling hanging
        } else if (args.direction.is_horizontal() || args.direction == BlockDirection::Up)
            && support.side_direction.is_some()
        {
            Some(get_sign_variant(args.block, true)) // Wall-hanging with post
        } else if support.above_is_valid {
            Some(args.block.id)
        } else {
            None // No valid placement
        }
    }

    /// Selects the appropriate standing sign variant.
    fn select_standing_variant(args: &OnPlaceArgs, support: &SupportInfo) -> BlockId {
        if args.direction.is_horizontal() && support.side_direction.is_some() {
            get_sign_variant(args.block, false) // Wall sign
        } else {
            args.block.id // Standing sign
        }
    }

    /// Calculates orientation for wall-hanging signs.
    fn calculate_wall_hanging_orientation(
        args: &OnPlaceArgs,
        support: &SupportInfo,
        is_sneaking: bool,
    ) -> (
        Option<pumpkin_data::block_properties::Facing>,
        Option<u8>,
        bool,
    ) {
        let wall_dir = if args.direction.is_horizontal() {
            args.direction
        } else {
            support.side_direction.unwrap_or(args.direction)
        };

        let player_yaw = args.player.get_entity().yaw.load();
        let facing = Self::calculate_wall_hanging_facing(wall_dir, player_yaw);

        let player_rot = args.player.get_entity().get_flipped_rotation_16();
        let rotation = Self::calculate_wall_hanging_rotation(wall_dir, player_rot, is_sneaking);

        let is_angled = rotation % 4 != 0;
        let attached = is_angled || is_sneaking;

        (Some(facing), Some(rotation), attached)
    }

    /// Calculates orientation for ceiling-hanging signs.
    fn calculate_ceiling_orientation(
        args: &OnPlaceArgs,
        is_sneaking: bool,
    ) -> (
        Option<pumpkin_data::block_properties::Facing>,
        Option<u8>,
        bool,
    ) {
        let rotation = if is_sneaking {
            args.player.get_entity().get_flipped_rotation_16()
        } else {
            // Snap to nearest cardinal
            let index = args.player.get_entity().get_flipped_rotation_16();
            ((index + 2) / 4 * 4) % 16
        };

        let is_angled = rotation % 4 != 0;
        let attached = is_angled || is_sneaking;

        (None, Some(rotation), attached)
    }

    /// Calculates orientation for wall signs.
    const fn calculate_wall_orientation(
        args: &OnPlaceArgs,
    ) -> (
        Option<pumpkin_data::block_properties::Facing>,
        Option<u8>,
        bool,
    ) {
        let facing = args.direction.opposite().to_facing();
        (Some(facing), None, false)
    }

    /// Calculates orientation for standing signs.
    fn calculate_standing_orientation(
        args: &OnPlaceArgs,
    ) -> (
        Option<pumpkin_data::block_properties::Facing>,
        Option<u8>,
        bool,
    ) {
        let rotation = args.player.get_entity().get_flipped_rotation_16();
        (None, Some(rotation), false)
    }

    /// Applies placement properties to a block.
    fn apply_placement_properties(block: &Block, placement: &SignPlacement) -> BlockStateId {
        use pumpkin_data::Property;
        [
            placement.facing.map(Property::Facing),
            placement
                .rotation
                .map(|rotation| Property::Rotation(rotation.min(15))),
            Some(Property::Attached(placement.attached)),
            Some(Property::Waterlogged(placement.waterlogged)),
        ]
        .into_iter()
        .flatten()
        .fold(block.default_state.id, |id, value| {
            block.with_property(id, value).unwrap_or(id)
        })
    }
}

impl BlockBehaviour for SignBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let is_hanging = args.block.name.contains("hanging");
        let support = Self::detect_support(args.world, args.position, is_hanging);

        let Some(placement) = Self::determine_placement(&args, &support) else {
            return BlockStateId::AIR; // Invalid placement
        };

        let actual_block = Block::from_id(placement.block_id);
        Self::apply_placement_properties(actual_block, &placement)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.block.name.contains("hanging") {
            args.world
                .add_block_entity(Arc::new(HangingSignBlockEntity::empty(*args.position)));
        } else {
            args.world
                .add_block_entity(Arc::new(SignBlockEntity::empty(*args.position)));
        }
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        if let Some(block_entity) = args.world.get_block_entity(args.position)
            && let Some(sign) = SignEntityRef::from_block_entity(&*block_entity)
        {
            args.world.update_block_entity(&block_entity);
            if !sign.is_waxed() && has_editable_text(sign.front_text()) {
                open_text_edit(
                    args.player,
                    sign.currently_editing_player(),
                    args.position,
                    true,
                );
            }
            return;
        }
        args.player.try_enqueue_packet_editioned(
            &COpenSignEditor::new(*args.position, true),
            &pumpkin_protocol::bedrock::client::open_sign::COpenSign::new(*args.position, true),
        );
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        let is_hanging = args.block.name.contains("hanging");
        let is_wall_sign = args.block.name.contains("wall");

        if args.player.is_none() {
            let support_dir = if is_wall_sign {
                get_wall_support_direction(args.block, args.state.id)
            } else if is_hanging {
                Some(BlockDirection::Up)
            } else {
                Some(BlockDirection::Down)
            };
            let Some(dir) = support_dir else {
                return false;
            };
            let support_pos = args.position.offset(dir.to_offset());
            let (block, state) = args.block_accessor.get_block_and_state(&support_pos);
            if !is_hanging {
                return state.is_solid();
            }
            let is_permissive = block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_LEAVES)
                || block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_ALL_SIGNS);
            return match dir {
                BlockDirection::Up => {
                    crate::block::can_support_center(
                        args.block_accessor,
                        &support_pos,
                        BlockDirection::Down,
                    ) || is_permissive
                }
                _ => state.is_side_solid(dir.opposite()) || is_permissive,
            };
        }

        let clicked_face = args
            .use_item_on
            .and_then(|u| pumpkin_data::BlockDirection::try_from(u.face.0).ok())
            .unwrap_or(pumpkin_data::BlockDirection::Up);

        // Detection for floor-to-wall attachment (broken rn)
        if is_hanging && clicked_face == BlockDirection::Up {
            for d in pumpkin_data::BlockDirection::horizontal() {
                let wall_pos = args.position.offset(d.to_offset());
                let (block, state) = args.block_accessor.get_block_and_state(&wall_pos);
                if state.is_side_solid(d.opposite().to_block_direction())
                    || block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_LEAVES)
                    || block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_ALL_SIGNS)
                {
                    return true;
                }
            }
        }

        // Standard support validation with permissive tags
        let support_pos = match clicked_face {
            BlockDirection::Up => args.position.down(),
            BlockDirection::Down => args.position.up(),
            _ => args.position.offset(clicked_face.opposite().to_offset()),
        };

        let (block, state) = args.block_accessor.get_block_and_state(&support_pos);
        let is_permissive = block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_LEAVES)
            || block.has_tag(&pumpkin_data::tag::Block::MINECRAFT_ALL_SIGNS);

        match clicked_face {
            // Standing signs need a legacy-solid block below,
            // mirroring `isSolid` in `StandingSignBlock::canSurvive`.
            BlockDirection::Up => !is_hanging && state.is_solid(),
            BlockDirection::Down => {
                is_hanging
                    && (crate::block::can_support_center(
                        args.block_accessor,
                        &support_pos,
                        BlockDirection::Down,
                    ) || is_permissive)
            }
            _ => {
                if is_hanging {
                    state.is_side_solid(clicked_face.opposite()) || is_permissive
                } else {
                    // Wall signs need a legacy-solid block behind them,
                    // mirroring `isSolid` in `WallSignBlock::canSurvive`.
                    state.is_solid()
                }
            }
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        args.world.remove_block_entity(args.position);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.state_id.is_waterlogged() {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }

        let is_hanging = args.block.name.contains("hanging");
        let is_wall_sign = args.block.name.contains("wall");

        // Determine the expected support direction
        let support_dir = if is_wall_sign {
            // Look up the 'facing' property to find the support behind the wall sign
            get_wall_support_direction(args.block, args.state_id)
        } else if is_hanging {
            // Ceiling-hanging signs always look Up
            Some(BlockDirection::Up)
        } else {
            // Standing signs always look Down
            Some(BlockDirection::Down)
        };

        if let Some(dir) = support_dir
            && args.direction == dir
        {
            let support_pos = args.position.offset(dir.to_offset());
            let support_state = args.world.get_block_state(&support_pos);

            let is_leaf = args
                .world
                .get_block(&support_pos)
                .has_tag(&pumpkin_data::tag::Block::MINECRAFT_LEAVES);

            let is_sign = args
                .world
                .get_block(&support_pos)
                .has_tag(&pumpkin_data::tag::Block::MINECRAFT_ALL_SIGNS);

            let is_valid = match dir {
                BlockDirection::Up => {
                    crate::block::can_support_center(args.world, &support_pos, BlockDirection::Down)
                        || is_leaf
                        || is_sign
                }
                // Standing signs survive on a legacy-solid block,
                // mirroring `isSolid` in `StandingSignBlock::canSurvive`.
                BlockDirection::Down => support_state.is_solid(),
                _ => {
                    if is_hanging {
                        support_state.is_side_solid(dir.opposite()) || is_leaf || is_sign
                    } else {
                        // Wall signs survive on a legacy-solid block,
                        // mirroring `isSolid` in `WallSignBlock::canSurvive`.
                        support_state.is_solid()
                    }
                }
            };

            if !is_valid {
                return BlockStateId::AIR;
            }
        }

        args.state_id
    }

    /// Handles normal use (right-click) on the sign block.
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
            let is_hanging = args.block.name.contains("hanging");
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
        } else if !other_player_is_editing_sign(
            args.player,
            sign_entity.currently_editing_player(),
            args.world,
            args.position,
        ) && args.player.may_build()
            && has_editable_text(text)
        {
            open_text_edit(
                args.player,
                sign_entity.currently_editing_player(),
                args.position,
                is_front_text,
            );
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

        let Some(pumpkin_item) = args
            .server
            .item_registry
            .get_pumpkin_item(args.item_stack.item.id)
        else {
            return BlockActionResult::PassToDefaultBlockAction;
        };

        let is_applicator = pumpkin_item.as_any().is::<HoneyCombItem>()
            || pumpkin_item.as_any().is::<GlowingInkSacItem>()
            || pumpkin_item.as_any().is::<InkSacItem>()
            || pumpkin_item.as_any().is::<DyeItem>();

        let has_applicator_to_use = is_applicator && args.player.may_build();

        if has_applicator_to_use
            && !sign_entity.is_waxed()
            && !other_player_is_editing_sign(
                args.player,
                sign_entity.currently_editing_player(),
                args.world,
                args.position,
            )
        {
            let is_front_text =
                is_facing_front_text(args.world, args.position, args.block, args.player);
            let text = sign_entity.get_text(is_front_text);

            let any_item = pumpkin_item.as_any();
            let mut result = BlockActionResult::PassToDefaultBlockAction;
            if let Some(honeycomb_item) = any_item.downcast_ref::<HoneyCombItem>() {
                result = honeycomb_item.apply_to_sign(&args, &block_entity, &sign_entity);
            } else if let Some(g_ink_sac_item) = any_item.downcast_ref::<GlowingInkSacItem>() {
                result = g_ink_sac_item.apply_to_sign(&args, &block_entity, text);
            } else if let Some(ink_sac_item) = any_item.downcast_ref::<InkSacItem>() {
                result = ink_sac_item.apply_to_sign(&args, &block_entity, text);
            } else if let Some(dye) = any_item.downcast_ref::<DyeItem>() {
                result = dye.apply_to_sign(&args, &block_entity, text);
            }

            if result == BlockActionResult::Success {
                execute_click_commands_if_present(
                    args.world,
                    args.player,
                    args.position,
                    text,
                    sign_entity.allow_op_features(),
                );
                if pumpkin_item.as_any().is::<GlowingInkSacItem>() {
                    args.player.trigger_advancement(
                        crate::entity::player::advancement::trigger::AdvancementTrigger::GlowedSign,
                    );
                }
                if !args.player.has_infinite_materials() {
                    args.item_stack.decrement(1);
                }
                return BlockActionResult::Success;
            }
        }

        BlockActionResult::PassToDefaultBlockAction
    }
}

/// Opens the sign text edit interface for the player and registers them as allowed editor.
fn open_text_edit(
    player: &Player,
    currently_editing_player: &Arc<Mutex<Option<Uuid>>>,
    position: &BlockPos,
    is_front_text: bool,
) {
    *currently_editing_player
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(player.gameprofile.id);
    player.try_enqueue_packet_editioned(
        &COpenSignEditor::new(*position, is_front_text),
        &pumpkin_protocol::bedrock::client::open_sign::COpenSign::new(*position, is_front_text),
    );
}

/// Checks if another player is actively editing the sign within reach.
fn other_player_is_editing_sign(
    player: &Player,
    currently_editing_player: &Arc<Mutex<Option<Uuid>>>,
    world: &World,
    position: &BlockPos,
) -> bool {
    let currently_editing = currently_editing_player
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(editing_player_id) = *currently_editing
        && editing_player_id != player.gameprofile.id
        && let Some(editing_player) = world.get_player_by_uuid(editing_player_id)
        && editing_player.can_interact_with_block_at(position, SIGN_EDIT_RANGE_BUFFER)
    {
        return true;
    }
    false
}

/// Checks whether all messages on the given sign text face are plain text or empty.
fn has_editable_text(text: &Text) -> bool {
    let messages = text
        .messages
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    messages.iter().all(|msg| is_plain_or_empty_text(msg))
}

fn is_plain_or_empty_text(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    if !text.starts_with('{') {
        return true;
    }
    match serde_json::from_str::<TextComponent>(text) {
        Ok(component) => {
            component.0.style.click_event.is_none()
                && component.0.style.hover_event.is_none()
                && component.0.extra.is_empty()
                && matches!(
                    *component.0.content,
                    pumpkin_util::text::TextContent::Text { .. }
                )
        }
        Err(_) => true,
    }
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

/// Shows an inline dialog from a `show_dialog` click event to a Java client.
fn show_inline_dialog(player: &Arc<Player>, dialog: &ClickPayload) {
    let NbtTag::Compound(compound) = dialog.to_nbt() else {
        debug!("Skipping sign show_dialog with a non-inline dialog");
        return;
    };
    if compound.is_empty() {
        debug!("Skipping sign show_dialog with an empty dialog");
        return;
    }
    let packet = CPlayShowDialog::new(IdOr::Value(DialogNBT::from_nbt(&compound)));
    player.try_send_client_packet(&packet);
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
        let Ok(component) = serde_json::from_str::<TextComponent>(message) else {
            continue;
        };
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
            ClickEvent::ShowDialog { dialog } => show_inline_dialog(player, &dialog),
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

/// Returns the direction of the block supporting the wall sign.
fn get_wall_support_direction(block: &Block, state_id: BlockStateId) -> Option<BlockDirection> {
    block.properties(state_id).and_then(|props| {
        let prop_map = props.to_props();
        prop_map.into_iter().find_map(|p| match p {
            pumpkin_data::Property::Facing(f) => Some(match f {
                pumpkin_data::block_properties::Facing::North => BlockDirection::South,
                pumpkin_data::block_properties::Facing::South => BlockDirection::North,
                pumpkin_data::block_properties::Facing::East => BlockDirection::West,
                _ => BlockDirection::East, // West and default case
            }),
            _ => None,
        })
    })
}

/// Helper to convert a regular sign to its wall variant.
/// Returns the block ID of the wall variant, or the base block's ID if not found.
fn get_sign_variant(base: &Block, is_hanging: bool) -> BlockId {
    let Some(wood_type) = base.wood_type else {
        return base.id;
    };

    let target_name = if is_hanging {
        // This is the variant that provides the "horizontal wooden post"
        format!("{}_wall_hanging_sign", wood_type.name)
    } else {
        format!("{}_wall_sign", wood_type.name)
    };

    pumpkin_data::Block::from_name(&target_name).map_or(base.id, |b| b.id)
}

fn is_facing_front_text(
    world: &World,
    location: &BlockPos,
    block: &Block,
    player: &Player,
) -> bool {
    let state_id = world.get_block_state_id(location);
    // Read properties dynamically: some sign types use a `rotation` property (0..15),
    // others (wall signs) use a `facing` property (north/south/west/east),
    // hanging signs may have `rotation` + `attached`.
    let mut rotation: f32 = 0.0;
    if let Some(props) = block.properties(state_id) {
        let prop_map = props.to_props();
        if let Some(r) = prop_map.iter().find_map(|p| match p {
            pumpkin_data::Property::Rotation(r) => Some(*r),
            _ => None,
        }) {
            rotation = get_yaw_from_rotation_16(r);
        } else if let Some(val) = prop_map.iter().find_map(|p| match p {
            pumpkin_data::Property::Facing(f) => Some(*f),
            _ => None,
        }) {
            rotation = match val {
                pumpkin_data::block_properties::Facing::North => 180.0,
                pumpkin_data::block_properties::Facing::West => 90.0,
                pumpkin_data::block_properties::Facing::East => -90.0,
                _ => 0.0,
            };
        }
    }
    let bounding_box = Vector3::new(0.5, 0.5, 0.5);

    let d = player.eye_position().x - (f64::from(location.0.x) + bounding_box.x);
    let d1 = player.eye_position().z - (f64::from(location.0.z) + bounding_box.z);

    let f = (d1.atan2(d).to_degrees() as f32) - 90.0;

    let diff = (f - rotation + 180.0).rem_euclid(360.0) - 180.0;
    diff.abs() <= 90.0
}

fn get_yaw_from_rotation_16(rotation: u8) -> f32 {
    f32::from(rotation) * 22.5
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placement(block: &Block, waterlogged: bool) -> SignPlacement {
        SignPlacement {
            block_id: block.id,
            facing: None,
            rotation: None,
            attached: false,
            waterlogged,
        }
    }

    /// `apply_placement_properties` matches property names as strings, so a
    /// renamed or missing `waterlogged` would silently stop waterlogging signs.
    #[test]
    fn placement_carries_waterlogging_into_the_state() {
        for block in [
            &Block::OAK_SIGN,
            &Block::OAK_WALL_SIGN,
            &Block::OAK_HANGING_SIGN,
            &Block::OAK_WALL_HANGING_SIGN,
        ] {
            for waterlogged in [false, true] {
                let state_id =
                    SignBlock::apply_placement_properties(block, &placement(block, waterlogged));
                assert_eq!(
                    state_id.is_waterlogged(),
                    waterlogged,
                    "{} placed with waterlogged={waterlogged}",
                    block.name
                );
            }
        }
    }

    #[test]
    fn sign_sound_types_match_the_extracted_wood_type() {
        for (block, expected) in [
            (&Block::OAK_SIGN, "minecraft:wood"),
            (&Block::OAK_HANGING_SIGN, "minecraft:hanging_sign"),
            (&Block::CHERRY_SIGN, "minecraft:cherry_wood"),
            (
                &Block::CHERRY_HANGING_SIGN,
                "minecraft:cherry_wood_hanging_sign",
            ),
        ] {
            assert_eq!(
                block.default_state.get_sound_type().name,
                expected,
                "{} block sound",
                block.name
            );
            let wood_sound = block.wood_type.map(|wood_type| {
                if block.name.contains("hanging") {
                    wood_type.hanging_sign_sound_type
                } else {
                    wood_type.sound_type
                }
            });
            assert_eq!(wood_sound, Some(expected), "{} wood type", block.name);
        }
    }

    #[test]
    fn wall_variant_uses_the_extracted_wood_type() {
        assert_eq!(
            get_sign_variant(&Block::OAK_SIGN, false),
            Block::OAK_WALL_SIGN.id
        );
        assert_eq!(
            get_sign_variant(&Block::BAMBOO_SIGN, false),
            Block::BAMBOO_WALL_SIGN.id
        );
        assert_eq!(
            get_sign_variant(&Block::CHERRY_HANGING_SIGN, true),
            Block::CHERRY_WALL_HANGING_SIGN.id
        );
    }
}
