use std::sync::Arc;

use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};
use pumpkin_util::PermissionLvl;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

use crate::command::CommandSource;
use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::core::bool::BoolArgumentType;
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};

const DESCRIPTION: &str = "Sets or queries a game rule value.";
const PERMISSION: &str = "minecraft:command.gamerule";

struct QueryExecutor(GameRule);

impl CommandExecutor for QueryExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let key = TextComponent::text(self.0.to_string());
        let level_info = context.server().level_info.load();
        let game_rule = level_info.game_rules.get(&self.0);
        let game_rule_i32_value = match game_rule {
            GameRuleValue::Int(value) => (*value).clamp(i32::MIN as i64, i32::MAX as i64) as i32,
            GameRuleValue::Bool(value) => *value as i32,
        };
        let value = TextComponent::text(game_rule.to_string());
        drop(level_info);

        context.source.send_feedback(
            TextComponent::translate_cross(
                "commands.gamerule.query",
                "commands.gamerule.query",
                [key, value],
            ),
            false,
        );

        Ok(game_rule_i32_value)
    }
}

struct SetIntExecutor(GameRule);

impl CommandExecutor for SetIntExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let key = TextComponent::text(self.0.to_string());
        let arg_value = IntegerArgumentType::get(context, "value")? as i64;

        let current_info = context.server().level_info.load();
        let mut new_info = (**current_info).clone();

        if let GameRuleValue::Int(raw_value) = new_info.game_rules.get_mut(&self.0) {
            *raw_value = arg_value;
        }

        context.server().level_info.store(Arc::new(new_info));

        let value_component = TextComponent::text(arg_value.to_string());
        context.source.send_feedback(
            TextComponent::translate_cross(
                "commands.gamerule.set",
                "commands.gamerule.set",
                [key, value_component],
            ),
            true,
        );

        Ok(arg_value.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
    }
}

struct SetBoolExecutor(GameRule);

impl CommandExecutor for SetBoolExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let key = TextComponent::text(self.0.to_string());
        let arg_value = BoolArgumentType::get(context, "value")?;

        let current_info = context.server().level_info.load();
        let mut new_info = (**current_info).clone();

        if let GameRuleValue::Bool(raw_value) = new_info.game_rules.get_mut(&self.0) {
            *raw_value = arg_value;
        }

        context.server().level_info.store(Arc::new(new_info));

        if self.0 == GameRule::AdvanceTime {
            // Sync the new clock state to clients, as World::set_game_rule does.
            let server = context.server();
            for world in server.worlds.load().iter() {
                let level_time = world
                    .level_time
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                level_time.send_time(world);
            }
        }

        if self.0 == GameRule::SpectatorsGenerateChunks {
            let server = context.server();
            for world in server.worlds.load().iter() {
                for player in world.players.load().iter() {
                    if player.is_spectator() {
                        player.update_chunk_tickets_for_gamemode();
                    }
                }
            }
        }

        let value_component = TextComponent::text(arg_value.to_string());
        context.source.send_feedback(
            TextComponent::translate_cross(
                "commands.gamerule.set",
                "commands.gamerule.set",
                [key, value_component],
            ),
            true,
        );

        Ok(arg_value as i32)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let mut cmd = command("gamerule", DESCRIPTION).requires(PERMISSION);
    let rule_registry = GameRuleRegistry::default();

    // Vanilla takes each rule by its name and by its namespaced id.
    for rule in GameRule::all() {
        for name in [rule.to_string(), format!("minecraft:{rule}")] {
            let enabled_rule = rule.clone();
            // Vanilla only registers the rules this world's features enable.
            let rule_literal = literal(name)
                .requires(move |source: &CommandSource| {
                    source.server.as_ref().is_none_or(|server| {
                        server.level_info.load().is_game_rule_enabled(&enabled_rule)
                    })
                })
                .executes(QueryExecutor(rule.clone()));
            let branch = match rule_registry.get(rule) {
                GameRuleValue::Int(_) => {
                    let arg = rule
                        .int_bounds()
                        .map_or_else(IntegerArgumentType::any, |(min, max)| {
                            IntegerArgumentType::new(min, max)
                        });
                    rule_literal.then(argument("value", arg).executes(SetIntExecutor(rule.clone())))
                }
                GameRuleValue::Bool(_) => rule_literal.then(
                    argument("value", BoolArgumentType).executes(SetBoolExecutor(rule.clone())),
                ),
            };
            cmd = cmd.then(branch);
        }
    }

    dispatcher.register(cmd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::CommandSender;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::MultiVersionJavaPacket;
    use pumpkin_protocol::java::client::play::{CKeepAlive, CUpdateTime};
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
    use pumpkin_protocol::ser::NetworkReadExt;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_util::math::vector3::Vector3;
    use tokio::io::BufReader;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn setting_advance_time_syncs_clock_rate_to_players() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "ClockViewer")?;
        let client = player.client.java().ok_or("Missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let source = CommandSource::new(
            CommandSender::Dummy,
            world.clone(),
            None,
            Vector3::default(),
            Vector2::default(),
            "test".to_string(),
            TextComponent::empty(),
            server.clone(),
        );
        let dispatcher = server.command_dispatcher.load();

        for (marker, value, expected_rate) in [(1, false, 0.0f32), (2, true, 1.0f32)] {
            let input = format!("gamerule advance_time {value}");
            assert_eq!(
                dispatcher.execute_input(&input, &source).ok(),
                Some(i32::from(value))
            );
            assert_eq!(server.level_info.load().game_rules.advance_time, value);

            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets = test_support::read_java_packets_through_marker(
                &mut decoder,
                CURRENT_MC_VERSION,
                marker,
            )
            .await?;
            let updates: Vec<_> = packets
                .iter()
                .filter(|packet| packet.id == CUpdateTime::to_id(CURRENT_MC_VERSION))
                .collect();
            assert_eq!(updates.len(), 1);

            let mut payload: &[u8] = updates[0].payload.as_ref();
            payload.get_i64_be()?;
            assert_eq!(payload.get_var_int()?.0, 1);
            assert_eq!(payload.get_var_int()?.0, 0);
            payload.get_var_long()?;
            payload.get_f32_be()?;
            assert_eq!(payload.get_f32_be()?, expected_rate);
        }

        drop(dispatcher);
        server.shutdown().await;
        Ok(())
    }
}
