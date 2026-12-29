#[allow(clippy::wildcard_imports)]
use super::*;
use crate::block::blocks::command::CommandBlock;
use pumpkin_data::{block_properties::BlockProperties, translation};

impl JavaClient {
    pub fn handle_set_command_block(&self, player: &Arc<Player>, packet: &SSetCommandBlock<'_>) {
        if !player.can_use_game_master_blocks() {
            player.send_system_message(&TextComponent::translate(
                translation::java::ADVMODE_NOTALLOWED,
                [],
            ));
            return;
        }
        let world = player.world();
        let edit = world
            .command_block_edit_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pos = packet.pos;
        let Some(block_entity) = world.get_block_entity(&pos) else {
            return;
        };
        let Some(entity) = block_entity.as_any().downcast_ref::<CommandBlockEntity>() else {
            return;
        };
        let Ok(mode) = CommandBlockMode::try_from(packet.mode) else {
            self.try_kick(&TextComponent::text("Invalid command block mode"));
            return;
        };
        let block = match mode {
            CommandBlockMode::Chain => &Block::CHAIN_COMMAND_BLOCK,
            CommandBlockMode::Repeating => &Block::REPEATING_COMMAND_BLOCK,
            CommandBlockMode::Impulse => &Block::COMMAND_BLOCK,
        };
        let (old_block, old_state) = world.get_block_and_state_id(&pos);
        if !CommandBlockLikeProperties::handles_block_id(old_block.id) {
            return;
        }
        let mut props = CommandBlockLikeProperties::from_state_id(old_state);
        props.conditional = packet.is_conditional();
        let state = props.to_state_id(block);
        let mode_changed = block != old_block;
        if old_state != state {
            if world
                .set_block_state_if(
                    &pos,
                    state,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK,
                    |current| current == old_state,
                )
                .is_none()
            {
                return;
            }
            if mode_changed {
                world.add_block_entity(block_entity.clone());
            }
        }
        entity.set_command(packet.command);
        entity
            .track_output
            .store(packet.track_output(), Ordering::Relaxed);
        if !packet.track_output() {
            entity.set_last_output(None);
        }
        let was_auto = entity.auto.swap(packet.is_automatic(), Ordering::Relaxed);
        CommandBlock::schedule_auto_if_needed(&world, entity, &pos, was_auto);
        if mode_changed
            && block == &Block::REPEATING_COMMAND_BLOCK
            && (packet.is_automatic() || entity.powered.load(Ordering::Relaxed))
        {
            CommandBlock::schedule(&world, block, entity);
        }
        world.update_block_entity(&block_entity);
        world.update_neighbour_for_output_signal(&pos, block);
        let enabled = world.level_info.load().game_rules.command_blocks_work;
        if enabled {
            entity.on_updated(&world);
        }
        drop(edit);
        if !packet.command.is_empty() {
            let key = if enabled {
                translation::java::ADVMODE_SETCOMMAND_SUCCESS
            } else {
                translation::java::ADVMODE_SETCOMMAND_DISABLED
            };
            player.send_system_message(&TextComponent::translate(
                key,
                [TextComponent::text(packet.command.to_owned())],
            ));
        }
    }
}
