//! World settings and metadata: generator type, name, spawn, difficulty and game rules.

use crate::entity::player::Player;
use crate::world::World;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_util::{Difficulty, math::position::BlockPos};
use pumpkin_world::generation::generator::WorldGenerator;
use std::sync::Arc;
use tracing::warn;

impl World {
    #[must_use]
    pub fn is_flat(&self) -> bool {
        // Vanilla ServerLevel.isFlat uses the Overworld generator for every dimension.
        let overworld_id = Dimension::OVERWORLD.minecraft_name;
        if let Some(server) = self.server.upgrade()
            && let Some(overworld) = server
                .worlds
                .load()
                .iter()
                .find(|world| world.dimension.minecraft_name == overworld_id)
        {
            return matches!(
                overworld.level.world_gen().as_ref(),
                WorldGenerator::Flat(_)
            );
        }
        if self.dimension.minecraft_name == overworld_id {
            return matches!(self.level.world_gen().as_ref(), WorldGenerator::Flat(_));
        }
        self.level_info
            .load()
            .world_gen_settings
            .dimensions
            .get(overworld_id)
            .is_some_and(|dimension| dimension.generator.generator_type == "minecraft:flat")
    }

    pub fn get_lighting_config(&self) -> LightingEngineConfig {
        self.server
            .upgrade()
            .map(|s| s.advanced_config.world.lighting)
            .unwrap_or_default()
    }

    /// Get the world folder name (e.g., `world`, `world_nether`, `world_the_end`).
    /// Falls back to "world" if the name cannot be determined.
    pub fn get_world_name(&self) -> &str {
        self.level
            .level_folder
            .root_folder
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("world")
    }

    /// Returns the configured shared world spawn block position and rotation.
    #[must_use]
    pub fn get_spawn_location(&self) -> (BlockPos, f32, f32) {
        let level_info = self.level_info.load();
        (
            BlockPos::new(level_info.spawn_x, level_info.spawn_y, level_info.spawn_z),
            level_info.spawn_yaw,
            level_info.spawn_pitch,
        )
    }

    #[must_use]
    pub fn is_in_spawn_protection(&self, player: &Player, position: &BlockPos) -> bool {
        let level_info = self.level_info.load();
        if level_info.spawn_dimension != self.dimension.minecraft_name {
            return false;
        }

        if player.permission_lvl.load() == pumpkin_util::permission::PermissionLvl::Four {
            return false;
        }

        let Some(server) = self.server.upgrade() else {
            return false;
        };

        let radius = server.basic_config.spawn_protection;
        if radius == 0 {
            return false;
        }

        let radius = i32::try_from(radius).unwrap_or(i32::MAX);
        let dx = (level_info.spawn_x - position.0.x).abs();
        let dz = (level_info.spawn_z - position.0.z).abs();

        dx <= radius && dz <= radius
    }

    pub fn set_difficulty(&self, difficulty: Difficulty) {
        self.level_info.rcu(|current_info| {
            let mut new_info = (**current_info).clone();
            new_info.difficulty = difficulty;
            new_info
        });
    }

    pub fn get_game_rule(&self, rule: &GameRule) -> GameRuleValue<i64, bool> {
        let level_info = self.level_info.load();
        match level_info.game_rules.get(rule) {
            GameRuleValue::Int(v) => GameRuleValue::Int(*v),
            GameRuleValue::Bool(v) => GameRuleValue::Bool(*v),
        }
    }

    /// Vanilla `GameRules.set`. Returns whether `value` was applied.
    pub fn set_game_rule(&self, rule: &GameRule, value: GameRuleValue<i64, bool>) -> bool {
        let level_info = self.level_info.clone();
        let result = self.level.coordinate_world_sync(move || {
            let mut applied = false;
            level_info.rcu(|current_info| {
                applied = false;
                if !current_info.is_game_rule_enabled(rule) {
                    warn!("Tried to set invalid game rule '{rule}' to value '{value}'");
                    return current_info.clone();
                }
                let mut new_info = (**current_info).clone();
                match (new_info.game_rules.get_mut(rule), &value) {
                    (GameRuleValue::Int(target), GameRuleValue::Int(val)) => {
                        if rule.int_bounds().is_some_and(|(min, max)| {
                            !(i64::from(min)..=i64::from(max)).contains(val)
                        }) {
                            warn!("Game rule {rule} value {val} is out of range");
                            return current_info.clone();
                        }
                        *target = *val;
                    }
                    (GameRuleValue::Bool(target), GameRuleValue::Bool(val)) => {
                        *target = *val;
                    }
                    _ => return current_info.clone(),
                }
                applied = true;
                Arc::new(new_info)
            });
            applied
        });
        match result {
            Ok(true) => {}
            Ok(false) => return false,
            Err(err) => {
                warn!(
                    "Failed to change game rule in world {}: {err}",
                    self.get_world_name()
                );
                return false;
            }
        }
        if *rule == GameRule::AdvanceTime {
            let clock = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let send_pending = self.clock_packet_queue.enqueue([clock.clone()]);
            drop(clock);
            if send_pending {
                self.clock_packet_queue.drain(|clock| clock.send_time(self));
            }
        }
        if *rule == GameRule::ImmediateRespawn {
            // Dimensions sharing this `level_info` see the new value too, so tell their
            // players as well. Fall back to this world when there is no server (tests).
            if let Some(server) = self.server.upgrade() {
                for world in server.worlds.load().iter() {
                    if Arc::ptr_eq(&world.level_info, &self.level_info) {
                        world.broadcast_immediate_respawn();
                    }
                }
            } else {
                self.broadcast_immediate_respawn();
            }
        }
        true
    }

    /// Tells every player in this world whether to show the death screen.
    ///
    /// The `/gamerule` command writes `level_info` itself instead of going through
    /// [`Self::set_game_rule`], so it has to call this too.
    pub(crate) fn broadcast_immediate_respawn(&self) {
        self.broadcast_packet_all(&self.immediate_respawn_event());
    }

    /// The packet that tells a client whether to show the death screen.
    pub(crate) fn immediate_respawn_event(&self) -> pumpkin_protocol::java::client::play::CGameEvent {
        let immediate = self.level_info.load().game_rules.immediate_respawn;
        pumpkin_protocol::java::client::play::CGameEvent::new(
            pumpkin_protocol::java::client::play::GameEvent::EnabledRespawnScreen,
            if immediate { 1.0 } else { 0.0 },
        )
    }

    pub fn is_spawning_monsters(&self) -> bool {
        let level_data = self.level_info.load();
        level_data.game_rules.spawn_mobs && level_data.game_rules.spawn_monsters
    }

    /// Returns whether monsters can be spawned in the world
    pub fn should_spawn_monsters(&self) -> bool {
        let level_data = self.level_info.load();
        level_data.game_rules.spawn_mobs
            && level_data.game_rules.spawn_monsters
            && level_data.difficulty != Difficulty::Peaceful
    }
}
