//! Breaking blocks: progress, drops, particles and the break event.
//!
//! Vanilla `Level.destroyBlock`.

use crate::block::blocks::beehive::BeehiveBlock;
use crate::block::blocks::infested::InfestedBlock;
use crate::block::blocks::shulker_box::ShulkerBoxBlock;
use crate::block::entities::BlockEntity;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::net::ClientPlatform;
use crate::plugin::block::block_break::BlockBreakEvent;
use crate::world::blocks::set::BlockChange;
use crate::world::{BlockEntityLookup, World, game_event, loot};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_protocol::bedrock::client::level_event::{CLevelEvent, LevelEvent};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CSetBlockDestroyStage, CWorldEvent};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;
use pumpkin_world::world::BlockFlags;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub enum BlockBreakingProgress {
    Start { stage: i32, speed: f32 },
    Update { stage: i32, speed: Option<f32> },
    Stop,
}

pub(in crate::world) fn bedrock_block_breaking_rate(speed: f32) -> i32 {
    (speed.clamp(0.0, 1.0) * f32::from(u16::MAX)) as i32
}

impl World {
    pub(crate) fn set_block_breaking(
        &self,
        from: &Entity,
        location: BlockPos,
        progress: BlockBreakingProgress,
    ) {
        let chunk_pos = location.chunk_position(); // pumpkin's BlockPos already has this method
        let (stage, bedrock_event) = match progress {
            BlockBreakingProgress::Start { stage, speed } => (
                stage,
                Some((
                    LevelEvent::BlockStartBreak,
                    bedrock_block_breaking_rate(speed),
                )),
            ),
            BlockBreakingProgress::Update { stage, speed } => (
                stage,
                speed.map(|speed| {
                    (
                        LevelEvent::BlockUpdateBreak,
                        bedrock_block_breaking_rate(speed),
                    )
                }),
            ),
            BlockBreakingProgress::Stop => (-1, Some((LevelEvent::BlockStopBreak, 0))),
        };
        let je_packet = CSetBlockDestroyStage::new(from.entity_id.into(), location, stage as i8);

        if let Some((event_id, data)) = bedrock_event {
            let be_packet = CLevelEvent {
                event_id: VarInt(event_id as i32),
                position: Vector3::new(
                    location.0.x as f32,
                    location.0.y as f32,
                    location.0.z as f32,
                ),
                data: VarInt(data),
            };

            if let Some(player) = self.get_player_by_uuid(from.entity_uuid)
                && let ClientPlatform::Bedrock(client) = player.client.as_ref()
                && let Ok(packet_data) = client.serialize_packet(&be_packet)
            {
                client.try_enqueue_packet(packet_data);
            }

            self.broadcast_to_chunk_except_editioned(
                chunk_pos,
                &[from.entity_uuid],
                &je_packet,
                &be_packet,
            );
        } else {
            self.broadcast_to_chunk_except(chunk_pos, &[from.entity_uuid], &je_packet);
        }
    }

    pub fn break_block(
        self: &Arc<Self>,
        position: &BlockPos,
        cause: Option<&Arc<Player>>,
        flags: BlockFlags,
    ) -> Option<BlockStateId> {
        self.break_block_inner(position, cause, flags, None, None, None)
    }

    /// Direct player mining, excluding secondary breaks such as the other half of a door.
    pub(crate) fn mine_block(
        self: &Arc<Self>,
        position: &BlockPos,
        player: &Arc<Player>,
        flags: BlockFlags,
        tool: &ItemStack,
    ) -> Option<BlockStateId> {
        self.break_block_inner(
            position,
            Some(player),
            flags,
            None,
            Some(player.as_ref()),
            Some(tool),
        )
    }

    /// Breaks a block on behalf of a non-player only if it still matches the
    /// expected state after the break event. Loot requires a successful write.
    pub(crate) fn break_block_if_state(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        breaker: Option<&dyn EntityBase>,
    ) -> Option<BlockStateId> {
        if !self.is_in_build_limit(*position) {
            return None;
        }
        self.break_block_inner(position, None, flags, Some(expected), breaker, None)
    }

    fn reject_protected_break(&self, cause: Option<&Arc<Player>>, position: &BlockPos) -> bool {
        if let Some(player) = cause
            && self.is_in_spawn_protection(player, position)
        {
            player.send_system_message(&TextComponent::translate_cross(
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                pumpkin_data::translation::java::BUILD_SPAWN_PROTECTION,
                [TextComponent::text(player.gameprofile.name.clone())],
            ));
            return true;
        }

        false
    }

    /// False when a `LootGenerateEvent` handler broke the block, or placed another one there.
    pub(crate) fn still_has_block_entity(
        &self,
        position: &BlockPos,
        expected: Option<&Arc<dyn BlockEntity>>,
    ) -> bool {
        expected.is_none_or(|expected| {
            self.get_block_entity(position)
                .is_some_and(|live| Arc::ptr_eq(&live, expected))
        })
    }

    fn will_destroy(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block_state: &'static BlockState,
        cause: Option<&Arc<Player>>,
        breaker: Option<&dyn EntityBase>,
        mining: bool,
    ) -> Option<&'static BlockState> {
        // Both tool and projectile shattering must wait for the break veto.
        let broken_block_state =
            crate::block::blocks::decorated_pot::DecoratedPotBlock::will_destroy(
                self,
                position,
                broken_block_state,
                cause,
                breaker,
            )?;
        // Block.playerWillDestroy runs after the break veto and before removal.
        if let Some(player) = cause.filter(|_| mining) {
            let target = self.get_block_entity(position);
            ShulkerBoxBlock::player_will_destroy(
                self,
                position,
                broken_block_state.id.to_block(),
                player,
            );
            self.emit_game_event_with_context(
                pumpkin_data::game_event::GameEvent::BlockDestroy.name(),
                position.to_centered_f64(),
                &game_event::GameEventContext::new(Some(player.as_ref()), Some(broken_block_state)),
            );
            if self.get_block_state_id(position) != broken_block_state.id
                || !self.still_has_block_entity(position, target.as_ref())
                || !Arc::ptr_eq(&player.world(), self)
            {
                return None;
            }
        }
        Some(broken_block_state)
    }

    fn break_block_inner(
        self: &Arc<Self>,
        position: &BlockPos,
        cause: Option<&Arc<Player>>,
        flags: BlockFlags,
        expected: Option<BlockStateId>,
        breaker: Option<&dyn EntityBase>,
        mining_tool: Option<&ItemStack>,
    ) -> Option<BlockStateId> {
        if self.reject_protected_break(cause, position) {
            return None;
        }

        let (broken_block, broken_block_state) = self.get_block_and_state(position);
        if broken_block_state.is_air() || expected.is_some_and(|id| id != broken_block_state.id) {
            return None;
        }

        let mut flags = flags;
        let state_id = broken_block_state.id;
        let (experience, heart) =
            self.fire_block_break_event(position, broken_block, state_id, cause, &mut flags)?;
        let state = self.will_destroy(
            position,
            broken_block_state,
            cause,
            breaker,
            mining_tool.is_some(),
        )?;
        let infested = broken_block.id.host_by_infested().is_some();
        let tool = mining_tool
            .cloned()
            .or_else(|| cause.map(|player| player.inventory().held_item()));
        let drops = !flags.contains(BlockFlags::SKIP_DROPS);
        let release = infested && drops && !cause.is_some_and(|player| player.is_creative());
        let params =
            self.break_loot_params(position, state, tool.clone(), breaker, cause.is_some());
        let player = cause.filter(|player| !player.is_creative());
        let evacuating_player = player.filter(|_| {
            tool.as_ref()
                .is_some_and(|tool| BeehiveBlock::releases_bees_when_mined(broken_block, tool))
        });
        let source = breaker.filter(|_| drops);
        if !BeehiveBlock::evacuate_for_drop(self, position, state_id, source, evacuating_player) {
            return None;
        }
        // Level.destroyBlock rolls against the live block. Player mining rolls after removal.
        let guarded_pot = broken_block == &Block::DECORATED_POT && expected.is_some();
        let rolled = ((infested || guarded_pot) && cause.is_none() && drops)
            .then(|| crate::block::roll_loot(self, broken_block, &params));
        let block_entity = player
            .filter(|_| broken_block != &Block::CREAKING_HEART && broken_block.has_block_entity())
            .and_then(|player| {
                self.get_block_entity(position)
                    .map(|entity| (player, entity))
            });
        // Publish the removal before a drop listener can refill a hive or replace the air.
        let removed = if broken_block == &Block::CREAKING_HEART {
            Some(self.remove_creaking_heart(position, state_id, flags, heart.as_ref(), |entity| {
                if let Some(player) = cause {
                    crate::block::blocks::creaking_heart::CreakingHeartBlock::player_will_destroy(
                        self, position, entity, player, experience,
                    );
                }
            })?)
        } else if infested || evacuating_player.is_some() {
            Some(self.remove_block_before_loot(position, state.id, flags)?)
        } else {
            None
        };
        let committed = if expected.is_some() && removed.is_none() {
            let replacement = Fluid::fluid_state_of(state.id).1.block_state_id;
            let previous = self.write_block_state_if(position, replacement, |id| id == state.id)?;
            Some((previous, replacement))
        } else {
            None
        };

        let target = self.get_block_entity(position);
        let creative_drop = cause
            .filter(|player| drops && player.is_creative())
            .and_then(|_| self.creative_drop(position, broken_block, state.id));
        let items = (drops && creative_drop.is_none()).then(|| {
            rolled.unwrap_or_else(|| crate::block::roll_loot(self, broken_block, &params))
        });
        if !self.still_has_block_entity(position, target.as_ref()) {
            return None;
        }
        let pending = (removed.is_none() && committed.is_none()).then_some(state.id);
        let outgoing = committed
            .as_ref()
            .and_then(|(change, _)| change.outgoing_entity.as_deref());
        if let Some(items) = items
            && !self.drop_break_loot(position, broken_block, &params, items, pending, outgoing)
        {
            return None;
        }

        let (broken_state_id, new_state_id) =
            removed.unwrap_or_else(|| self.replace_broken_block_state(position, flags, committed));
        if let Some((spawn_pos, stack)) = creative_drop {
            self.drop_creative_stack(position, spawn_pos, stack);
        }
        if release {
            let spawn_tool = tool.as_ref().unwrap_or(ItemStack::EMPTY);
            InfestedBlock::spawn_after_break(self, position, spawn_tool);
        }
        if let Some((player, entity)) = block_entity
            && let Some(tool) = tool
        {
            entity.on_player_destroyed(self, broken_state_id, player, &tool);
        }
        self.notify_block_broken(position, broken_state_id, new_state_id, cause);
        Some(broken_state_id)
    }

    fn creative_drop(
        &self,
        position: &BlockPos,
        broken_block: &Block,
        state_id: BlockStateId,
    ) -> Option<(Vector3<f64>, ItemStack)> {
        BeehiveBlock::creative_drop_stack(self, position, broken_block, state_id)
            .map(|stack| (position.to_f64(), stack))
            .or_else(|| {
                ShulkerBoxBlock::creative_drop_stack(self, position, broken_block)
                    .map(|stack| (position.to_centered_f64(), stack))
            })
    }

    fn drop_creative_stack(
        self: &Arc<Self>,
        position: &BlockPos,
        spawn_pos: Vector3<f64>,
        stack: ItemStack,
    ) {
        if stack.is_empty() {
            return;
        }
        // The stack already owns the outgoing block entity's components.
        for item in crate::block::fire_block_drop_event(self, position, vec![stack]) {
            self.spawn_item_at(spawn_pos, item);
        }
    }

    fn break_loot_params<'a>(
        &'a self,
        position: &BlockPos,
        broken_block_state: &'static BlockState,
        tool: Option<ItemStack>,
        breaker: Option<&'a dyn EntityBase>,
        player_break: bool,
    ) -> loot::LootContextParameters<'a> {
        loot::LootContextParameters {
            world: Some(self),
            tool: tool.filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(if breaker.is_some() {
                position.to_centered_f64()
            } else {
                position.to_f64()
            }),
            this_entity: breaker,
            killed_by_player: Some(player_break),
            ..Default::default()
        }
    }

    /// Drops the broken block's loot. Returns `false` when a drop listener replaced the block
    /// still `pending` removal, which stops the break; a moved player still loses the block,
    /// or it could be mined again.
    // TODO: vanilla removes the block before `playerDestroy` drops its loot.
    fn drop_break_loot(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        params: &loot::LootContextParameters,
        items: Vec<ItemStack>,
        pending: Option<BlockStateId>,
        outgoing: Option<&dyn BlockEntity>,
    ) -> bool {
        if broken_block == &Block::DECORATED_POT && outgoing.is_some() {
            // The committed write already detached the pot that owns the decorations.
            for stack in crate::block::finish_loot_with_entity(
                self,
                broken_block,
                position,
                params.tool.as_ref(),
                items,
                outgoing,
            ) {
                self.drop_stack(position, stack);
            }
        } else {
            crate::block::drop_rolled_loot(self, broken_block, position, true, params, items);
        }
        pending.is_none_or(|state| self.get_block_state_id(position) == state)
    }

    pub(crate) fn remove_creaking_heart(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
        heart: Option<&Arc<dyn BlockEntity>>,
        on_removed: impl FnOnce(&dyn BlockEntity),
    ) -> Option<(BlockStateId, BlockStateId)> {
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let change = self.write_block_state_checked(
            position,
            replacement,
            |id| id == expected,
            |live| match (heart, live) {
                (Some(expected), Some(current)) => Arc::ptr_eq(expected, current),
                (None, None) => true,
                _ => false,
            },
        )?;
        // A death or drop listener can place a new heart, even with the same state.
        if let Some(entity) = change.outgoing_entity.as_deref() {
            on_removed(entity);
        }
        Some((
            self.on_block_state_set(position, change, replacement, flags),
            replacement,
        ))
    }

    pub(in crate::world) fn remove_block_before_loot(
        self: &Arc<Self>,
        position: &BlockPos,
        expected: BlockStateId,
        flags: BlockFlags,
    ) -> Option<(BlockStateId, BlockStateId)> {
        let replacement = Fluid::fluid_state_of(expected).1.block_state_id;
        let previous =
            self.set_block_state_if(position, replacement, flags, |id| id == expected)?;
        Some((previous, replacement))
    }

    fn replace_broken_block_state(
        self: &Arc<Self>,
        position: &BlockPos,
        flags: BlockFlags,
        committed: Option<(BlockChange, BlockStateId)>,
    ) -> (BlockStateId, BlockStateId) {
        if let Some((previous, replacement)) = committed {
            return (
                self.on_block_state_set(position, previous, replacement, flags),
                replacement,
            );
        }
        // Level.destroyBlock: the fluid's legacy block, air when empty.
        let replacement = Fluid::fluid_state_of(self.get_block_state_id(position))
            .1
            .block_state_id;
        (
            self.set_block_state(position, replacement, flags),
            replacement,
        )
    }

    fn fire_block_break_event(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_block: &'static Block,
        state: BlockStateId,
        cause: Option<&Arc<Player>>,
        flags: &mut BlockFlags,
    ) -> Option<(u32, Option<Arc<dyn BlockEntity>>)> {
        let heart = if broken_block == &Block::CREAKING_HEART {
            match self.get_block_entity_if_chunk_loaded(position) {
                BlockEntityLookup::Loaded(heart) => heart,
                BlockEntityLookup::Unloaded => return None,
            }
        } else {
            None
        };
        let original_pot = (broken_block == &Block::DECORATED_POT && cause.is_none())
            .then(|| self.get_block_entity(position))
            .flatten();
        if flags.contains(BlockFlags::SKIP_DROPS)
            && cause.is_some_and(|p| p.gamemode.load() == pumpkin_util::GameMode::Creative)
            && (ShulkerBoxBlock::has_creative_drop(self, position, broken_block)
                || BeehiveBlock::creative_drop_stack(self, position, broken_block, state).is_some())
        {
            flags.remove(BlockFlags::SKIP_DROPS);
        }

        let mut event = BlockBreakEvent::new(
            self.clone(),
            cause.cloned(),
            broken_block,
            *position,
            cause
                .filter(|_| broken_block == &Block::CREAKING_HEART)
                .map_or(0, |player| {
                    crate::block::blocks::creaking_heart::CreakingHeartBlock::break_experience(
                        self, state, player,
                    )
                }),
            !flags.contains(BlockFlags::SKIP_DROPS),
        );
        if let Some(server) = self.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        // handlers may also replace the block or move the player
        if event.cancelled
            || self.get_block_state_id(position) != state
            || original_pot.is_some_and(|original| {
                !self
                    .get_live_block_entity(position)
                    .is_some_and(|live| Arc::ptr_eq(&original, &live))
            })
            || cause.is_some_and(|player| !Arc::ptr_eq(&player.world(), self))
        {
            return None;
        }
        if event.drop {
            flags.remove(BlockFlags::SKIP_DROPS);
        } else {
            flags.insert(BlockFlags::SKIP_DROPS);
        }
        Some((event.exp, heart))
    }

    fn destroy_particles_event(block: &Block) -> WorldEvent {
        if block == &Block::STRAW_BED {
            WorldEvent::ParticlesDestroyBlock
        } else {
            WorldEvent::ParticlesAndSoundDestroyBlock
        }
    }

    fn notify_block_broken(
        self: &Arc<Self>,
        position: &BlockPos,
        broken_state_id: BlockStateId,
        new_state_id: BlockStateId,
        cause: Option<&Arc<Player>>,
    ) {
        let broken_block = Block::from_state_id(broken_state_id);
        if !broken_block.is_air() && broken_state_id != new_state_id {
            let event = if cause.is_some() {
                WorldEvent::ParticlesAndSoundDestroyBlock
            } else {
                Self::destroy_particles_event(broken_block)
            };
            // Java predicts its own break effect; Bedrock needs the server event.
            self.sync_world_event_from(
                cause.map(AsRef::as_ref),
                event,
                *position,
                broken_state_id.as_u16().into(),
            );
            let be_packet = CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(broken_state_id) as i32),
            };
            self.broadcast_to_chunk_bedrock(position.chunk_position(), &be_packet);
        }
        if broken_state_id != new_state_id {
            crate::entity::mob::piglin_ai::PiglinAi::on_guarded_block_broken(
                self,
                broken_block,
                cause,
            );
        }
    }

    #[must_use]
    pub fn get_block_drops(
        self: &Arc<Self>,
        position: &BlockPos,
        tool: Option<ItemStack>,
        entity: Option<&dyn EntityBase>,
    ) -> Vec<ItemStack> {
        let (block, state) = self.get_block_and_state(position);
        if state.is_air() {
            return Vec::new();
        }
        if state.tool_required()
            && !tool
                .as_ref()
                .is_some_and(|stack| stack.is_correct_for_drops(block))
        {
            return Vec::new();
        }
        let Some(loot_table) = block.loot_table.and_then(|key| self.get_loot_table(key)) else {
            return Vec::new();
        };
        let seed: i64 = rand::random();
        let params = crate::world::loot::LootContextParameters {
            world: Some(self),
            tool: Some(tool.unwrap_or_else(|| ItemStack::EMPTY.clone())),
            block_state: Some(state),
            position: Some(position.to_f64()),
            this_entity: entity,
            ..Default::default()
        };
        let mut items = crate::world::loot::generate_loot_from_handle(&loot_table, seed, &params);
        let tool_for_components = params.tool.as_ref();
        if !items.is_empty()
            && let Some(block_entity) = self.get_block_entity(position)
        {
            for stack in &mut items {
                if block_entity.is_loot_item(block, stack) {
                    block_entity.collect_loot_components(stack, tool_for_components);
                }
            }
        }
        items
    }

    pub fn break_block_naturally(
        self: &Arc<Self>,
        position: &BlockPos,
        tool: Option<ItemStack>,
        trigger_effect: bool,
        mut flags: BlockFlags,
    ) -> bool {
        let (broken_block, broken_block_state) = self.get_block_and_state(position);
        if broken_block_state.is_air() {
            return false;
        }

        let infested = broken_block.id.host_by_infested().is_some();
        let can_harvest = !broken_block_state.tool_required()
            || tool
                .as_ref()
                .is_none_or(|stack| stack.is_correct_for_drops(broken_block));
        let claims_drops = !flags.contains(BlockFlags::SKIP_DROPS) && can_harvest;
        // Copied first: the loot context below takes `tool`.
        let spawn_tool = (infested && claims_drops)
            .then(|| tool.clone().unwrap_or_else(|| ItemStack::EMPTY.clone()));

        let params = loot::LootContextParameters {
            world: Some(self),
            tool: tool.filter(|item| !item.is_empty()),
            block_state: Some(broken_block_state),
            position: Some(position.to_f64()),
            ..Default::default()
        };
        let target = self.get_block_entity(position);
        let items = claims_drops.then(|| crate::block::roll_loot(self, broken_block, &params));
        if !self.still_has_block_entity(position, target.as_ref()) {
            return false;
        }
        flags.insert(BlockFlags::SKIP_DROPS);
        let removed = if infested {
            let Some(change) =
                self.remove_block_before_loot(position, broken_block_state.id, flags)
            else {
                return false;
            };
            Some(change)
        } else {
            None
        };

        if let Some(items) = items {
            crate::block::drop_rolled_loot(self, broken_block, position, true, &params, items);
        }

        let (broken_state_id, new_state_id) =
            removed.unwrap_or_else(|| self.replace_broken_block_state(position, flags, None));
        if let Some(spawn_tool) = spawn_tool {
            InfestedBlock::spawn_after_break(self, position, &spawn_tool);
        }
        let broken_block = Block::from_state_id(broken_state_id);
        if trigger_effect && !broken_block.is_air() && broken_state_id != new_state_id {
            let je_packet = CWorldEvent::new(
                Self::destroy_particles_event(broken_block) as i32,
                *position,
                broken_state_id.as_u16().into(),
                false,
            );
            let be_packet = CLevelEvent {
                event_id: VarInt(LevelEvent::ParticlesDestroyBlock as i32),
                position: position.to_centered_f64().to_f32_lossy(),
                data: VarInt(BlockState::to_be_network_id(broken_state_id) as i32),
            };
            self.broadcast_to_chunk_editioned(position.chunk_position(), &je_packet, &be_packet);
        }

        broken_state_id != new_state_id || !broken_block.is_air()
    }
}
