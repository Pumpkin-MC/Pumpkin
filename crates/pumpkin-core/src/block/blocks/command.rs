use std::sync::{Arc, atomic::Ordering};

use super::redstone::block_receives_redstone_power;
use crate::block::entities::{BlockEntity, command_block::CommandBlockEntity};
use crate::command::CommandSender;
use crate::entity::EntityBase;
use crate::{
    block::{
        BlockBehaviour, BlockMetadata, CanPlaceAtArgs, NormalUseArgs, OnNeighborUpdateArgs,
        OnPlaceArgs, OnScheduledTickArgs, registry::BlockActionResult,
    },
    server::Server,
    world::World,
};

use pumpkin_data::block_properties::CommandBlockLikeProperties;
use pumpkin_data::{Block, BlockId, BlockState, BlockStateId, FacingExt, Mirror, Rotation};

use pumpkin_protocol::{codec::var_int::VarInt, java::client::play::CBlockEntityData};
use pumpkin_util::{math::position::BlockPos, text::TextComponent};
use pumpkin_world::tick::TickPriority;
use tracing::warn;

pub struct CommandBlock;

impl CommandBlock {
    fn conditions_met(world: &World, pos: &BlockPos) -> bool {
        let props = CommandBlockLikeProperties::from_state_id(world.get_block_state_id(pos));
        if !props.conditional {
            return true;
        }
        let behind = pos.offset(props.facing.opposite().to_block_direction().to_offset());
        matches!(
            world.get_block(&behind).id,
            BlockId::COMMAND_BLOCK
                | BlockId::CHAIN_COMMAND_BLOCK
                | BlockId::REPEATING_COMMAND_BLOCK
        ) && Self::entity(world, &behind)
            .is_some_and(|entity| entity.success_count.load(Ordering::Relaxed).cast_signed() > 0)
    }

    fn mark_condition_met(
        world: &World,
        command_block: &CommandBlockEntity,
        pos: &BlockPos,
    ) -> bool {
        let condition_met = Self::conditions_met(world, pos);
        if command_block
            .condition_met
            .swap(condition_met, Ordering::AcqRel)
            != condition_met
        {
            command_block.dirty.store(true, Ordering::Relaxed);
        }
        condition_met
    }

    pub(crate) fn schedule_auto_if_needed(
        world: &World,
        entity: &CommandBlockEntity,
        pos: &BlockPos,
        previous_auto: bool,
    ) {
        if let Some(block) = Self::prepare_auto_tick(world, entity, pos, previous_auto) {
            Self::enqueue_tick(world, block, entity.position);
        }
    }

    pub(crate) fn prepare_auto_tick(
        world: &World,
        entity: &CommandBlockEntity,
        pos: &BlockPos,
        previous_auto: bool,
    ) -> Option<&'static Block> {
        let block = world.get_block(pos);
        (!previous_auto
            && entity.auto.load(Ordering::Relaxed)
            && !entity.powered.load(Ordering::Relaxed)
            && matches!(
                block.id,
                BlockId::COMMAND_BLOCK | BlockId::REPEATING_COMMAND_BLOCK
            ))
        .then(|| {
            Self::mark_condition_met(world, entity, &entity.position);
            block
        })
    }

    pub(crate) fn schedule(world: &World, block: &Block, entity: &CommandBlockEntity) {
        Self::mark_condition_met(world, entity, &entity.position);
        Self::enqueue_tick(world, block, entity.position);
    }

    pub(crate) fn enqueue_tick(world: &World, block: &Block, pos: BlockPos) {
        world.schedule_block_tick(block, pos, 1, TickPriority::Normal);
    }

    /// Mirrors vanilla CommandBlock.setPoweredAndUpdate: only a power edge mutates
    /// the powered state, and a REDSTONE-mode rising edge records the condition and
    /// schedules execution one tick later. Chain/automatic blocks do not schedule
    /// themselves from the edge.
    fn update(world: &World, block: &Block, command_block: &CommandBlockEntity, powered: bool) {
        let was_powered = command_block.powered.load(Ordering::Relaxed);
        if was_powered == powered {
            return;
        }

        command_block.powered.store(powered, Ordering::Relaxed);
        command_block.dirty.store(true, Ordering::Relaxed);
        if !powered
            || command_block.auto.load(Ordering::Relaxed)
            || block.id == Block::CHAIN_COMMAND_BLOCK.id
        {
            return;
        }

        Self::schedule(world, block, command_block);
    }

    fn perform_command(
        server: &Arc<Server>,
        world: &Arc<World>,
        entity: &Arc<CommandBlockEntity>,
        command: &str,
    ) -> bool {
        let now = world.get_world_age();
        if entity.last_execution.load(Ordering::Relaxed) == now {
            return false;
        }
        entity.dirty.store(true, Ordering::Relaxed);
        if command.eq_ignore_ascii_case("Searge") {
            entity.set_last_output(Some(TextComponent::text("#itzlipofutzli")));
            entity.success_count.store(1, Ordering::Relaxed);
            return true;
        }
        entity.success_count.store(0, Ordering::Relaxed);
        if world.level_info.load().game_rules.command_blocks_work && !command.is_empty() {
            entity.set_last_output(None);
            let source =
                CommandSender::command_block(entity.clone(), world.clone()).into_source(server);
            server
                .command_dispatcher
                .load()
                .handle_command(&source, command);
            source.output.close_command_block_output();
        }
        let last = if entity.update_last_execution.load(Ordering::Relaxed) {
            world.get_world_age()
        } else {
            CommandBlockEntity::NO_LAST_EXECUTION
        };
        entity.last_execution.store(last, Ordering::Relaxed);
        true
    }

    fn chain_execute(server: &Arc<Server>, world: &Arc<World>, start: BlockPos) {
        let limit = world
            .level_info
            .load()
            .game_rules
            .max_command_sequence_length
            .max(0);
        let mut remaining = limit;
        let mut pos = start;
        while remaining > 0 {
            remaining -= 1;
            let (block, state) = world.get_block_and_state_id(&pos);
            if block != &Block::CHAIN_COMMAND_BLOCK {
                break;
            }
            let Some(entity) = Self::entity(world, &pos) else {
                break;
            };
            let props = CommandBlockLikeProperties::from_state_id(state);
            if entity.powered.load(Ordering::Relaxed) || entity.auto.load(Ordering::Relaxed) {
                if Self::mark_condition_met(world, &entity, &pos) {
                    if !Self::perform_command(server, world, &entity, &entity.get_command()) {
                        break;
                    }
                    world.update_neighbour_for_output_signal(&pos, block);
                } else if props.conditional {
                    entity.reset_success();
                }
            }
            pos = pos.offset(props.facing.to_block_direction().to_offset());
        }
        if remaining == 0 {
            warn!("Command Block chain tried to execute more than {limit} steps!");
        }
    }

    fn entity(world: &World, pos: &BlockPos) -> Option<Arc<CommandBlockEntity>> {
        Arc::downcast::<CommandBlockEntity>(world.get_block_entity(pos)?).ok()
    }

    pub(crate) fn set_placed_by(
        world: &World,
        block: &Block,
        entity: &CommandBlockEntity,
        has_data: bool,
    ) {
        if has_data {
            Self::schedule_auto_if_needed(world, entity, &entity.position, false);
        } else {
            entity.track_output.store(
                world.level_info.load().game_rules.send_command_feedback,
                Ordering::Relaxed,
            );
            entity
                .auto
                .store(block == &Block::CHAIN_COMMAND_BLOCK, Ordering::Relaxed);
        }
        Self::update(
            world,
            block,
            entity,
            block_receives_redstone_power(world, &entity.position),
        );
    }
}

impl BlockMetadata for CommandBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::COMMAND_BLOCK,
            BlockId::CHAIN_COMMAND_BLOCK,
            BlockId::REPEATING_COMMAND_BLOCK,
        ]
        .into()
    }
}

impl BlockBehaviour for CommandBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = CommandBlockLikeProperties::default(args.block);
        props.facing = args.player.get_entity().get_entity_facing_order()[0].opposite();
        props.to_state_id(args.block)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        if !args.player.can_use_game_master_blocks() {
            return BlockActionResult::Pass;
        }
        let Some(entity) = Self::entity(args.world, args.position) else {
            return BlockActionResult::Pass;
        };
        if let Some(client) = args.player.client.java() {
            let mut nbt = pumpkin_nbt::NbtCompound::new();
            entity.write_nbt(&mut nbt);
            match pumpkin_nbt::Nbt::from(nbt).try_write_unnamed() {
                Ok(bytes) => {
                    client.try_send_packet(&CBlockEntityData::new(
                        *args.position,
                        VarInt(entity.get_id() as i32),
                        bytes.as_ref().into(),
                    ));
                }
                Err(error) => {
                    tracing::error!(
                        "Failed to serialize command block NBT at {:?}: {error}",
                        args.position
                    );
                }
            }
        }
        BlockActionResult::SuccessServer
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if let Some(entity) = Self::entity(args.world, args.position) {
            Self::update(
                args.world,
                args.block,
                &entity,
                block_receives_redstone_power(args.world, args.position),
            );
        }
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let world = args.world;
        let pos = args.position;
        let Some(entity) = Self::entity(world, pos) else {
            return;
        };
        let Some(server) = world.server.upgrade() else {
            return;
        };
        let (block, state) = world.get_block_and_state_id(pos);
        let props = CommandBlockLikeProperties::from_state_id(state);
        let repeating = block == &Block::REPEATING_COMMAND_BLOCK;
        if repeating || block == &Block::COMMAND_BLOCK {
            let was_met = entity.condition_met.load(Ordering::Acquire);
            if repeating {
                Self::mark_condition_met(world, &entity, pos);
            }
            if was_met {
                let command = entity.get_command();
                if command.is_empty() {
                    entity.reset_success();
                } else {
                    Self::perform_command(&server, world, &entity, &command);
                }
                Self::chain_execute(
                    &server,
                    world,
                    pos.offset(props.facing.to_block_direction().to_offset()),
                );
            } else if props.conditional {
                entity.reset_success();
            }
            if repeating
                && (entity.powered.load(Ordering::Relaxed) || entity.auto.load(Ordering::Relaxed))
            {
                world.schedule_block_tick(block, *pos, 1, TickPriority::Normal);
            }
        }
        world.update_neighbour_for_output_signal(pos, block);
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        args.player
            .is_none_or(crate::entity::player::Player::can_use_game_master_blocks)
    }

    fn get_comparator_output(&self, args: crate::block::GetComparatorOutputArgs<'_>) -> Option<u8> {
        let entity = Self::entity(args.world, args.position)?;
        Some(
            entity
                .success_count
                .load(Ordering::Acquire)
                .cast_signed()
                .clamp(0, i32::from(u8::MAX)) as u8,
        )
    }

    fn mirror(&self, block: &Block, state: BlockStateId, mirror: Mirror) -> &'static BlockState {
        let facing = CommandBlockLikeProperties::from_state_id(state)
            .facing
            .to_block_direction();
        self.rotate(block, state, mirror.get_rotation_for_direction(facing))
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: Rotation,
    ) -> &'static BlockState {
        let mut props = CommandBlockLikeProperties::from_state_id(state_id);
        props.facing = rotation
            .rotate(props.facing.to_block_direction())
            .to_facing();
        BlockState::from_id(props.to_state_id(block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::test_support::TestServer;
    use pumpkin_data::block_properties::Facing;
    use pumpkin_data::{
        dimension::Dimension,
        game_rules::{GameRule, GameRuleValue},
    };
    use pumpkin_protocol::java::server::play::SSetCommandBlock;
    use pumpkin_util::{GameMode, PermissionLvl};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn place(
        world: &Arc<World>,
        pos: BlockPos,
        block: &Block,
        facing: Facing,
    ) -> Result<Arc<CommandBlockEntity>, Box<dyn std::error::Error>> {
        let mut props = CommandBlockLikeProperties::default(block);
        props.facing = facing;
        world.set_block_state(&pos, props.to_state_id(block), BlockFlags::empty());
        CommandBlock::entity(world, &pos).ok_or_else(|| "missing command block".into())
    }

    #[tokio::test]
    async fn command_block_chain_turns_skips_inactive_and_stops_on_reentry() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let start = BlockPos::new(4, 64, 4);
        world
            .level
            .loaded_chunks
            .insert(start.chunk_position(), ChunkData::empty_sync(0, 0));
        let chain = &Block::CHAIN_COMMAND_BLOCK;
        let turn = place(&world, start, chain, Facing::East)?;
        turn.auto.store(false, Ordering::Relaxed);
        let middle = place(&world, BlockPos::new(5, 64, 4), chain, Facing::South)?;
        let end = place(&world, BlockPos::new(5, 64, 5), chain, Facing::North)?;
        end.set_command("sEaRgE");
        for limit in [0, 2, 3] {
            assert!(world.set_game_rule(
                &GameRule::MaxCommandSequenceLength,
                GameRuleValue::Int(limit)
            ));
            CommandBlock::chain_execute(&server, &world, start);
            assert_eq!(end.success_count.load(Ordering::Relaxed), 0);
            assert_eq!(middle.condition_met.load(Ordering::Relaxed), limit > 0);
        }
        middle
            .last_execution
            .store(CommandBlockEntity::NO_LAST_EXECUTION, Ordering::Relaxed);
        CommandBlock::chain_execute(&server, &world, start);
        assert_eq!(end.success_count.load(Ordering::Relaxed), 1);
        assert!(!turn.condition_met.load(Ordering::Relaxed));
        Ok(())
    }

    #[tokio::test]
    async fn command_block_feedback_and_result_are_independent() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(4, 64, 4);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let entity = place(&world, pos, &Block::COMMAND_BLOCK, Facing::East)?;
        entity.update_last_execution.store(false, Ordering::Relaxed);
        let run = |command| CommandBlock::perform_command(&server, &world, &entity, command);
        assert!(world.set_game_rule(&GameRule::SendCommandFeedback, GameRuleValue::Bool(false)));
        let sender = CommandSender::command_block(entity.clone(), world.clone());
        assert!(world.set_game_rule(&GameRule::CommandBlockOutput, GameRuleValue::Bool(true)));
        assert!(sender.should_broadcast_console_to_ops());
        assert!(!sender.should_receive_feedback());
        assert!(world.set_game_rule(&GameRule::CommandBlockOutput, GameRuleValue::Bool(false)));
        assert!(!sender.should_broadcast_console_to_ops());
        sender.close_command_block_output();
        sender.send_message(TextComponent::text("late"));
        assert!(entity.get_last_output().is_none());
        assert!(run("/time query daytime"));
        assert_eq!(entity.success_count.load(Ordering::Relaxed), 1);
        assert!(entity.get_last_output().is_none());
        assert!(run("no_such_command"));
        assert_eq!(entity.success_count.load(Ordering::Relaxed), 0);
        assert!(entity.get_last_output().is_some());
        entity.track_output.store(false, Ordering::Relaxed);
        assert!(run("time query daytime"));
        assert_eq!(entity.success_count.load(Ordering::Relaxed), 1);
        assert!(entity.get_last_output().is_none());
        assert!(world.set_game_rule(&GameRule::CommandBlocksWork, GameRuleValue::Bool(false)));
        assert!(run("time query daytime"));
        assert_eq!(entity.success_count.load(Ordering::Relaxed), 0);
        Ok(())
    }

    #[tokio::test]
    async fn command_block_concurrent_edits_keep_mode_and_command_together() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(4, 64, 4);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let entity = place(&world, pos, &Block::COMMAND_BLOCK, Facing::Up)?;
        let (first, _first_peer) = test_support::java_sound_recipient(&server, &world, "First")?;
        let (second, _second_peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
        for player in [&first, &second] {
            player.gamemode.store(GameMode::Creative);
            player.permission_lvl.store(PermissionLvl::Two);
        }
        let impulse = first.client.java().ok_or("missing client")?;
        let repeating = second.client.java().ok_or("missing client")?;
        let manual = SSetCommandBlock {
            pos,
            command: "say impulse",
            mode: VarInt(2),
            flags: 0,
        };
        let automatic = SSetCommandBlock {
            pos,
            command: "say repeat",
            mode: VarInt(1),
            flags: SSetCommandBlock::FLAG_AUTOMATIC,
        };
        for _ in 0..64 {
            rayon::join(
                || impulse.handle_set_command_block(&first, &manual),
                || repeating.handle_set_command_block(&second, &automatic),
            );
            let repeats = world.get_block(&pos) == &Block::REPEATING_COMMAND_BLOCK;
            assert_eq!(
                entity.get_command(),
                if repeats {
                    automatic.command
                } else {
                    manual.command
                }
            );
            assert_eq!(entity.auto.load(Ordering::Relaxed), repeats);
        }
        Ok(())
    }

    #[tokio::test]
    async fn command_block_editor_requires_permission_and_preserves_powered_entity() -> TestResult {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = BlockPos::new(4, 64, 4);
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
        let entity = place(&world, pos, &Block::COMMAND_BLOCK, Facing::Up)?;
        entity.powered.store(true, Ordering::Relaxed);
        entity.success_count.store(3, Ordering::Relaxed);
        entity.set_last_output(Some(TextComponent::text("old")));
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Editor")?;
        let client = player.client.java().ok_or("missing client")?;
        let packet = SSetCommandBlock {
            pos,
            command: "/say hi",
            mode: VarInt(1),
            flags: SSetCommandBlock::FLAG_CONDITIONAL,
        };
        player.gamemode.store(GameMode::Creative);
        player.permission_lvl.store(PermissionLvl::Zero);
        client.handle_set_command_block(&player, &packet);
        assert_eq!(world.get_block(&pos), &Block::COMMAND_BLOCK);
        assert!(entity.get_command().is_empty());
        player.permission_lvl.store(PermissionLvl::Two);
        client.handle_set_command_block(&player, &packet);
        assert!(Arc::ptr_eq(
            &entity,
            &CommandBlock::entity(&world, &pos).ok_or("missing entity")?
        ));
        assert_eq!(entity.get_command(), packet.command);
        assert_eq!(entity.success_count.load(Ordering::Relaxed), 0);
        assert!(entity.get_last_output().is_none());
        let props = CommandBlockLikeProperties::from_state_id(world.get_block_state_id(&pos));
        assert_eq!(props.facing, Facing::Up);
        assert!(props.conditional);
        assert!(world.is_block_tick_scheduled(&pos, &Block::REPEATING_COMMAND_BLOCK));
        Ok(())
    }
}
