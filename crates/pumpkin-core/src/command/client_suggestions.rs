use pumpkin_protocol::{
    bedrock::client::CommandPermissionLevel,
    codec::var_int::VarInt,
    java::client::play::{
        ArgumentType, CCommands, ProtoNode, ProtoNodeType, StringProtoArgBehavior,
    },
};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::command::CommandSource;
use crate::command::node::{
    attached::{AttachedNode, NodeId},
    dispatcher::CommandDispatcher,
    tree::{ROOT_NODE_ID, Tree},
};
use crate::entity::player::Player;
use crate::plugin::player::player_command_send::PlayerCommandSendEvent;
use crate::server::Server;
use pumpkin_protocol::bedrock::client::available_commands::{
    CAvailableCommands, CommandData, EnumData, OverloadData, ParamData, arg_flags, arg_types,
};
use pumpkin_protocol::java::client::play::SuggestionProviders;

fn filter_sent_commands(
    player: &Arc<Player>,
    server: &Arc<Server>,
    roots: &mut Vec<(NodeId, Option<&str>)>,
) {
    if !server
        .plugin_manager
        .has_handlers::<PlayerCommandSendEvent>()
    {
        return;
    }
    let names = roots
        .iter()
        .filter_map(|(_, name)| name.map(str::to_owned))
        .collect();
    let event = PlayerCommandSendEvent::new(player.clone(), names);
    let event = server.plugin_manager.fire_blocking(server, event);
    let allowed: FxHashSet<_> = event.commands.into_iter().collect();
    roots.retain(|(_, name)| name.is_none_or(|name| allowed.contains(name)));
}

fn wire_literal_name(literal: &str) -> &str {
    if literal.starts_with("//") {
        &literal[1..]
    } else {
        literal
    }
}

// Both //set and its automatic /set alias have the same wire name. Keep the
// primary node so its arguments survive filtering on both editions.
fn visible_wire_root(tree: &Tree, id: NodeId, literal: &str) -> bool {
    if !literal.starts_with('/') {
        return true;
    }
    let wire = wire_literal_name(literal);
    let Some(short) = tree.get(wire) else {
        return true;
    };
    let short = NodeId::from(short);
    if let Some(target) = tree[short].redirect().and_then(|link| tree.resolve(link))
        && let AttachedNode::Command(command) = &tree[target]
        && command.meta.literal.strip_prefix('/') == Some(wire)
    {
        return id == target;
    }
    id == short
}

fn usable_root_children<'a>(
    dispatcher: &'a CommandDispatcher,
    source: &CommandSource,
) -> Vec<(NodeId, Option<&'a str>)> {
    let tree = &dispatcher.tree;
    tree[ROOT_NODE_ID]
        .children_ref()
        .values()
        .copied()
        .filter(|&id| tree.can_use(id, source))
        .filter_map(|id| {
            let (lowercase, literal) = match &tree[id] {
                AttachedNode::Literal(child) => (
                    child.meta.literal_lowercase.as_str(),
                    child.meta.literal.as_ref(),
                ),
                AttachedNode::Command(child) => (
                    child.meta.literal_lowercase.as_str(),
                    child.meta.literal.as_ref(),
                ),
                _ => return Some((id, None)),
            };
            (!dispatcher.is_disabled(lowercase) && visible_wire_root(tree, id, literal))
                .then(|| (id, Some(wire_literal_name(literal))))
        })
        .collect()
}

pub fn send_c_commands_packet(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &CommandDispatcher,
) {
    player.try_send_client_packet(&build_java_commands_packet(player, server, dispatcher));
}

fn build_java_commands_packet<'a>(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &'a CommandDispatcher,
) -> CCommands<'a> {
    let tree = &dispatcher.tree;
    let source = player.get_command_source(server);
    let mut roots = usable_root_children(dispatcher, &source);
    let usable_roots: FxHashSet<_> = roots.iter().map(|(id, _)| *id).collect();
    // The event filters root links. A retained alias can still redirect to a permitted primary.
    filter_sent_commands(player, server, &mut roots);
    let visible_roots: FxHashSet<_> = roots.into_iter().map(|(id, _)| id).collect();
    let visible_roots = &visible_roots;
    let children = |id: NodeId| {
        tree[id]
            .children_ref()
            .values()
            .copied()
            .filter(move |child| id != ROOT_NODE_ID || visible_roots.contains(child))
    };
    let mut indices: FxHashMap<NodeId, Option<usize>> = tree[ROOT_NODE_ID]
        .children_ref()
        .values()
        .filter(|id| !usable_roots.contains(*id))
        .map(|&id| (id, None))
        .collect();
    let mut nodes: Vec<(NodeId, Option<usize>)> = Vec::new();
    let mut pending = vec![ROOT_NODE_ID];
    while let Some(id) = pending.pop() {
        let first_in_chain = nodes.len();
        let mut previous: Option<usize> = None;
        let mut next = Some(id);
        while let Some(id) = next {
            if let Some(&index) = indices.get(&id) {
                // The Java client accepts redirects back to an ancestor, but rejects
                // cycles made entirely of redirect edges.
                if let (Some(previous), Some(index)) = (previous, index)
                    && index < first_in_chain
                {
                    nodes[previous].1 = Some(index);
                }
                break;
            }
            if id != ROOT_NODE_ID && !usable_roots.contains(&id) && !tree.can_use(id, &source) {
                indices.insert(id, None);
                break;
            }

            let index = nodes.len();
            indices.insert(id, Some(index));
            nodes.push((id, None));
            if let Some(previous) = previous {
                nodes[previous].1 = Some(index);
            }
            previous = Some(index);
            pending.extend(children(id));
            next = tree[id]
                .redirect()
                .and_then(|redirect| tree.resolve(redirect));
        }
    }

    let proto_nodes = nodes
        .into_iter()
        .map(|(id, redirect)| {
            let node = &tree[id];
            let children = children(id)
                .filter_map(|id| indices.get(&id).copied().flatten())
                .map(|index| VarInt(index as i32))
                .collect();
            ProtoNode {
                children,
                node_type: java_node_type(node, redirect.map(|index| index as i32)),
            }
        })
        .collect();
    CCommands::new(proto_nodes, VarInt(0))
}

fn java_node_type(node: &AttachedNode, redirect_target: Option<i32>) -> ProtoNodeType<'_> {
    let is_executable = node.command().is_some();
    match node {
        AttachedNode::Root(_) => ProtoNodeType::Root,
        AttachedNode::Literal(literal) => ProtoNodeType::Literal {
            name: wire_literal_name(&literal.meta.literal),
            is_executable,
            redirect_target,
            restricted: false,
        },
        AttachedNode::Command(command) => ProtoNodeType::Literal {
            name: wire_literal_name(&command.meta.literal),
            is_executable,
            redirect_target,
            restricted: false,
        },
        AttachedNode::Argument(argument) => {
            let arg_type = &argument.meta.argument_type;
            ProtoNodeType::Argument {
                name: &argument.meta.name,
                is_executable,
                parser: arg_type.client_side_parser(),
                override_suggestion_type: if argument.meta.suggestion_provider.is_some() {
                    Some(SuggestionProviders::AskServer)
                } else {
                    arg_type.override_suggestion_providers()
                },
                redirect_target,
                restricted: false,
            }
        }
    }
}

struct BuilderContext<'a> {
    enum_values: &'a mut Vec<String>,
    enums: &'a mut Vec<EnumData>,
    source: &'a CommandSource,
}

pub fn send_bedrock_commands_packet(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &CommandDispatcher,
) {
    let packet = build_bedrock_commands_packet(player, server, dispatcher);
    if let crate::net::ClientPlatform::Bedrock(bedrock_client) = player.client.as_ref()
        && let Ok(data) = bedrock_client.serialize_packet(&packet)
    {
        bedrock_client.try_enqueue_packet(data);
    }
}

fn build_bedrock_commands_packet(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &CommandDispatcher,
) -> CAvailableCommands {
    let mut enum_values: Vec<String> = Vec::new();
    let mut enums: Vec<EnumData> = Vec::new();
    let mut commands: Vec<CommandData> = Vec::new();
    let source = player.get_command_source(server);
    let tree = &dispatcher.tree;
    let mut roots = usable_root_children(dispatcher, &source);
    // Reuse the first emitted overload list for each permitted target. Dynamic
    // requirements must only run once per player, regardless of alias count.
    let mut usable: FxHashMap<NodeId, Option<usize>> =
        roots.iter().map(|(id, _)| (*id, None)).collect();
    let mut denied: FxHashSet<NodeId> = FxHashSet::default();
    filter_sent_commands(player, server, &mut roots);
    for (id, name) in roots {
        let Some(name) = name else { continue };
        let node = &tree[id];
        // Bedrock has no Brigadier redirects. Advertise the target's permitted overloads
        // under its alias only when the player can use the target.
        let target = node
            .redirect()
            .and_then(|link| tree.resolve(link))
            .filter(|&target| {
                if usable.contains_key(&target) {
                    return true;
                }
                if denied.contains(&target) {
                    return false;
                }
                let allowed = matches!(
                    tree[target],
                    AttachedNode::Literal(_) | AttachedNode::Argument(_)
                ) && tree.can_use(target, &source);
                if !allowed {
                    denied.insert(target);
                }
                allowed
            })
            .unwrap_or(id);
        let description = match node {
            AttachedNode::Command(command) => command.meta.description.to_string(),
            _ => String::new(),
        };
        let mut overloads = Vec::new();
        if node.command().is_some() {
            overloads.push(OverloadData {
                is_chaining: false,
                parameter_data: Vec::new(),
            });
        }
        if let Some(&Some(index)) = usable.get(&target) {
            for overload in &commands[index].overloads {
                // The zero-argument form belongs to the root, not the redirect target.
                if !overload.parameter_data.is_empty() {
                    overloads.push(OverloadData {
                        is_chaining: overload.is_chaining,
                        parameter_data: overload.parameter_data.clone(),
                    });
                }
            }
        } else {
            usable.insert(target, Some(commands.len()));
            let mut ctx = BuilderContext {
                enum_values: &mut enum_values,
                enums: &mut enums,
                source: &source,
            };
            let children = tree.get_children(target);
            collect_overloads_from_attached(tree, &children, &[], &mut overloads, &mut ctx);
        }
        if overloads.is_empty() {
            overloads.push(OverloadData {
                is_chaining: false,
                parameter_data: Vec::new(),
            });
        }

        commands.push(CommandData {
            name: name.to_string(),
            description,
            flags: 0,
            permission_level: CommandPermissionLevel::Any.into(),
            alias_enum: -1,
            command_data_chained_subcommand_indexes: Vec::new(),
            overloads,
        });
    }

    CAvailableCommands {
        enum_values,
        chained_subcommand_values: Vec::new(),
        post_fixes: Vec::new(),
        chained_subcommand_data: Vec::new(),
        enum_data: enums,
        commands,
        soft_enums: Vec::new(),
        constraints: Vec::new(),
    }
}

fn collect_overloads_from_attached(
    tree: &Tree,
    child_ids: &[NodeId],
    current_params: &[ParamData],
    overloads: &mut Vec<OverloadData>,
    ctx: &mut BuilderContext,
) {
    for &child_id in child_ids {
        if !tree.can_use(child_id, ctx.source) {
            continue;
        }
        let node = &tree[child_id];

        match node {
            AttachedNode::Literal(lit) => {
                let name = lit.meta.literal.as_ref();
                let enum_idx = ensure_command_enum(
                    ctx.enums,
                    ctx.enum_values,
                    &format!("SubCommand_{name}"),
                    &[name.to_string()],
                );
                let mut params = current_params.to_vec();
                params.push(ParamData {
                    name: name.to_string(),
                    parse_symbol: arg_flags::ARG_FLAG_VALID
                        | arg_flags::ARG_FLAG_ENUM
                        | enum_idx as u32,
                    is_optional: false,
                    options: 0,
                });
                let grandchild_ids: Vec<NodeId> = node.children_ref().values().copied().collect();
                if lit.owned.command.is_some() {
                    overloads.push(OverloadData {
                        is_chaining: false,
                        parameter_data: params.clone(),
                    });
                }
                collect_overloads_from_attached(tree, &grandchild_ids, &params, overloads, ctx);
            }
            AttachedNode::Command(cmd) => {
                let name = cmd.meta.literal.as_ref();
                let enum_idx = ensure_command_enum(
                    ctx.enums,
                    ctx.enum_values,
                    &format!("SubCommand_{name}"),
                    &[name.to_string()],
                );
                let mut params = current_params.to_vec();
                params.push(ParamData {
                    name: name.to_string(),
                    parse_symbol: arg_flags::ARG_FLAG_VALID
                        | arg_flags::ARG_FLAG_ENUM
                        | enum_idx as u32,
                    is_optional: false,
                    options: 0,
                });
                let grandchild_ids: Vec<NodeId> = node.children_ref().values().copied().collect();
                if cmd.owned.command.is_some() {
                    overloads.push(OverloadData {
                        is_chaining: false,
                        parameter_data: params.clone(),
                    });
                }
                collect_overloads_from_attached(tree, &grandchild_ids, &params, overloads, ctx);
            }
            AttachedNode::Argument(arg) => {
                let kind = &arg.meta.argument_type;
                let parse_symbol = if let Some(choices) = kind.choices() {
                    let index = ensure_command_enum(
                        ctx.enums,
                        ctx.enum_values,
                        &format!("Choices_{}", child_id.0),
                        choices,
                    );
                    arg_flags::ARG_FLAG_VALID | arg_flags::ARG_FLAG_ENUM | index as u32
                } else {
                    bedrock_param_type(&kind.client_side_parser())
                };
                let mut params = current_params.to_vec();
                params.push(ParamData {
                    name: arg.meta.name.to_string(),
                    parse_symbol,
                    is_optional: false,
                    options: 0,
                });
                let grandchild_ids: Vec<NodeId> = node.children_ref().values().copied().collect();
                if arg.owned.command.is_some() {
                    overloads.push(OverloadData {
                        is_chaining: false,
                        parameter_data: params.clone(),
                    });
                }
                collect_overloads_from_attached(tree, &grandchild_ids, &params, overloads, ctx);
            }
            AttachedNode::Root(_) => {}
        }
    }
}

fn ensure_enum_value(enum_values: &mut Vec<String>, value: &str) -> u32 {
    let index = enum_values
        .iter()
        .position(|v| v == value)
        .unwrap_or_else(|| {
            enum_values.push(value.to_string());
            enum_values.len() - 1
        });
    index as u32
}

fn ensure_command_enum(
    enums: &mut Vec<EnumData>,
    enum_values: &mut Vec<String>,
    name: &str,
    values: &[String],
) -> usize {
    if let Some(pos) = enums.iter().position(|e| e.name == name) {
        return pos;
    }

    enums.push(EnumData {
        name: name.to_string(),
        values: values
            .iter()
            .map(|val| ensure_enum_value(enum_values, val))
            .collect(),
    });

    enums.len() - 1
}

const fn bedrock_param_type(arg: &ArgumentType) -> u32 {
    let base = match arg {
        ArgumentType::Integer { .. } | ArgumentType::Long { .. } | ArgumentType::Time { .. } => {
            arg_types::ARG_TYPE_INT
        }
        ArgumentType::Float { .. } | ArgumentType::Double { .. } => arg_types::ARG_TYPE_FLOAT,
        ArgumentType::Bool => arg_types::ARG_TYPE_INT,
        ArgumentType::Entity { .. }
        | ArgumentType::GameProfile
        | ArgumentType::ScoreHolder { .. } => arg_types::ARG_TYPE_TARGET,
        ArgumentType::BlockPos | ArgumentType::ColumnPos => arg_types::ARG_TYPE_BLOCK_POS,
        ArgumentType::Vec3 { .. }
        | ArgumentType::Vec2 { .. }
        | ArgumentType::Rotation
        | ArgumentType::Angle => arg_types::ARG_TYPE_ENTITY_POS,
        ArgumentType::String(StringProtoArgBehavior::GreedyPhrase) => arg_types::ARG_TYPE_RAW_TEXT,
        ArgumentType::Message => arg_types::ARG_TYPE_MESSAGE,
        ArgumentType::IntRange | ArgumentType::FloatRange => arg_types::ARG_TYPE_INT_RANGE,
        ArgumentType::ItemSlot | ArgumentType::ItemSlots => arg_types::ARG_TYPE_EQUIPMENT_SLOT,
        ArgumentType::Component
        | ArgumentType::Style
        | ArgumentType::NbtCompound
        | ArgumentType::NbtTag
        | ArgumentType::NbtPath => arg_types::ARG_TYPE_JSON,
        ArgumentType::Operation => arg_types::ARG_TYPE_OPERATOR,
        // Default to STRING for non-converted types as it's the most compatible fallback.
        _ => arg_types::ARG_TYPE_STRING,
    };
    base | arg_flags::ARG_FLAG_VALID
}

#[cfg(test)]
mod tests {
    use crate::test_support::TestServer;
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use arc_swap::ArcSwap;
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ConnectionState,
        codec::var_int::VarInt,
        java::{
            client::play::CCommands, packet_decoder::TCPNetworkDecoder, server::play::SChatCommand,
        },
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };
    use pumpkin_util::GameMode;
    use uuid::Uuid;

    use super::{
        ProtoNodeType, build_bedrock_commands_packet, build_java_commands_packet,
        send_c_commands_packet,
    };
    use crate::{
        command::{
            argument_builder::{ArgumentBuilder, argument, command, literal},
            argument_types::core::string::StringArgumentType,
            context::command_context::CommandContext,
            node::{
                CommandExecutor, CommandExecutorResult, Redirection, dispatcher::CommandDispatcher,
            },
        },
        data::VanillaData,
        entity::player::Player,
        net::{
            ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
            java::{JavaClient, pending::PendingConnection},
        },
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            player::{
                player_command_preprocess::PlayerCommandPreprocessEvent,
                player_command_send::PlayerCommandSendEvent,
            },
        },
        server::Server,
    };

    struct NoopExecutor;

    impl CommandExecutor for NoopExecutor {
        fn execute(&self, _context: &CommandContext) -> CommandExecutorResult {
            Ok(1)
        }
    }

    struct CountingExecutor(Arc<AtomicUsize>);

    impl CommandExecutor for CountingExecutor {
        fn execute(&self, _context: &CommandContext) -> CommandExecutorResult {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(1)
        }
    }

    struct CommandFilterHandler {
        seen: Arc<Mutex<Vec<String>>>,
    }

    impl EventRwHandler<PlayerCommandSendEvent> for CommandFilterHandler {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerCommandSendEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                *self
                    .seen
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = event.commands.clone();
                event.commands.retain(|cmd| cmd != "hidden_cmd");
                event.commands.push("op_only_cmd".to_string());
                event.commands.push("nonexistent_cmd".to_string());
            })
        }
    }

    struct CommandPreprocessHandler;

    impl EventRwHandler<PlayerCommandPreprocessEvent> for CommandPreprocessHandler {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerCommandPreprocessEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.command == "blocked_cmd" {
                    event.cancelled = true;
                } else if event.command == "alias_cmd" {
                    event.command = "counted_cmd".to_string();
                }
            })
        }
    }

    fn test_server_and_player()
    -> Result<(TestServer, Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let basic = BasicConfiguration {
            default_level_name: directory
                .path()
                .join("world")
                .to_string_lossy()
                .into_owned(),
            allow_nether: false,
            allow_end: false,
            ..Default::default()
        };
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let server = TestServer::configured(
            directory,
            Server::new(
                basic,
                advanced,
                TelemetryConfig::default(),
                VanillaData::default(),
                vec![],
            ),
        )?;
        let (player, peer) = test_player(&server)?;
        Ok((server, player, peer))
    }

    fn test_player(
        server: &Arc<Server>,
    ) -> Result<(Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let (transport, peer) = tokio::io::duplex(65536);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            "127.0.0.1:25565".parse()?,
            0,
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(server),
        );
        let profile = GameProfile {
            id: Uuid::new_v4(),
            name: "CmdEventTest".into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        let mut client =
            JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
        client.connection_state.store(ConnectionState::Play);
        client.start_outgoing_packet_task();
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Java(client)),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        Ok((player, peer))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn command_send_event_filters_root_commands_without_adding_unpermitted_ones()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, peer) = test_server_and_player()?;

        let mut dispatcher = CommandDispatcher::default();
        dispatcher.register(command("allowed_cmd", "allowed").executes(NoopExecutor));
        dispatcher.register(command("hidden_cmd", "hidden").executes(NoopExecutor));
        dispatcher.register(
            command("op_only_cmd", "op")
                .requires("minecraft:command.op")
                .executes(NoopExecutor),
        );

        let seen = Arc::new(Mutex::new(Vec::new()));
        server.plugin_manager.register_blocking(
            Arc::new(CommandFilterHandler { seen: seen.clone() }),
            EventPriority::Normal,
            None,
        );

        send_c_commands_packet(&player, &server, &dispatcher);

        let seen_cmds = seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(seen_cmds, vec!["allowed_cmd", "hidden_cmd"]);

        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packet =
            tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet()).await??;
        assert_eq!(packet.id, CCommands::to_id(CURRENT_MC_VERSION));

        let mut cursor = &packet.payload[..];
        let node_count = cursor.get_var_int()?.0;
        assert_eq!(node_count, 2);
        let root_flags = cursor.get_u8()?;
        assert_eq!(root_flags, 0);
        let root_children_len = cursor.get_var_int()?.0;
        assert_eq!(root_children_len, 1);
        let only_child_idx = cursor.get_var_int()?.0;
        assert_eq!(only_child_idx, 1);
        assert_eq!(cursor.get_u8()?, 5);
        assert_eq!(cursor.get_var_int()?.0, 0);
        assert_eq!(&*cursor.get_str()?, "allowed_cmd");
        assert_eq!(cursor.get_var_int()?.0, 0);
        assert!(cursor.is_empty());

        if let Some(client) = player.client.java() {
            client.close();
            client.await_tasks().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn retained_alias_keeps_arguments_without_advertising_the_primary()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, _peer) = test_server_and_player()?;
        let mut dispatcher = CommandDispatcher::default();
        dispatcher.register_with_aliases(
            command("hidden_cmd", "Warp").then(literal("list").executes(NoopExecutor)),
            &["w"],
        );
        server.plugin_manager.register_blocking(
            Arc::new(CommandFilterHandler {
                seen: Arc::default(),
            }),
            EventPriority::Normal,
            None,
        );

        let java = build_java_commands_packet(&player, &server, &dispatcher);
        let roots = &java.nodes[usize::try_from(java.root_node_index.0)?].children;
        assert_eq!(roots.len(), 1);
        let alias = &java.nodes[usize::try_from(roots[0].0)?];
        let ProtoNodeType::Literal {
            name: "w",
            redirect_target: Some(target),
            ..
        } = alias.node_type
        else {
            return Err("Missing alias redirect".into());
        };
        assert_eq!(java.nodes[usize::try_from(target)?].children.len(), 1);
        let bedrock = build_bedrock_commands_packet(&player, &server, &dispatcher);
        assert_eq!(bedrock.commands.len(), 1);
        assert_eq!(bedrock.commands[0].name, "w");
        assert_eq!(bedrock.commands[0].overloads[0].parameter_data.len(), 1);
        if let Some(client) = player.client.java() {
            client.close();
            client.await_tasks().await;
        }
        Ok(())
    }

    fn dispatcher_with_redirects() -> Result<CommandDispatcher, &'static str> {
        let mut dispatcher = CommandDispatcher::default();
        let warp = dispatcher.register_with_aliases(
            command("warp", "Warp commands")
                .then(literal("list").executes(NoopExecutor))
                .then(
                    literal("set")
                        .requires("test:manage")
                        .then(literal("destination").executes(NoopExecutor)),
                )
                .then(literal("run").redirect(Redirection::Root))
                .build(),
            &["w"],
        );
        dispatcher.register(
            command("//paint", "Paint blocks")
                .then(argument("block", StringArgumentType::SingleWord).executes(NoopExecutor)),
        );
        let set = *dispatcher.tree[warp].children.get("set").ok_or("No set")?;
        dispatcher.register(command("shortcut", "Set a warp").redirect(Redirection::Local(set)));
        let only = dispatcher.register(command("only", "Redirect-only target"));
        let cycle = dispatcher.register(command("cycle", "Cyclic redirect"));
        dispatcher.tree[cycle].redirect = Some(Redirection::Local(cycle.into()));

        let target = dispatcher.tree.add_child(
            warp.into(),
            literal("target")
                .then(argument("value", StringArgumentType::SingleWord).executes(NoopExecutor)),
        );
        assert_eq!(
            dispatcher.tree[warp].children.remove("target"),
            Some(target)
        );
        dispatcher.tree[only].redirect = Some(Redirection::Local(target));
        Ok(dispatcher)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn command_packets_omit_denied_nodes_and_resolve_redirects()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, denied, _denied_peer) = test_server_and_player()?;
        let (allowed, _allowed_peer) = test_player(&server)?;
        server
            .permission_manager
            .set_permission(allowed.gameprofile.id, "test:manage", true);

        let dispatcher = dispatcher_with_redirects()?;
        for (player, permitted) in [(&denied, false), (&allowed, true)] {
            let packet = build_java_commands_packet(player, &server, &dispatcher);
            let root = usize::try_from(packet.root_node_index.0)?;
            assert!(matches!(packet.nodes[root].node_type, ProtoNodeType::Root));
            let mut named_nodes = std::collections::HashMap::new();
            for (index, node) in packet.nodes.iter().enumerate() {
                for child in &node.children {
                    assert!(usize::try_from(child.0)? < packet.nodes.len());
                }
                if let ProtoNodeType::Literal {
                    name,
                    redirect_target,
                    restricted,
                    ..
                }
                | ProtoNodeType::Argument {
                    name,
                    redirect_target,
                    restricted,
                    ..
                } = node.node_type
                {
                    assert!(!restricted);
                    let redirect = redirect_target.map(usize::try_from).transpose()?;
                    assert!(redirect.is_none_or(|target| target < packet.nodes.len()));
                    named_nodes.insert(name, (index, redirect));
                }
            }
            let (paint, _) = named_nodes["/paint"];
            assert_eq!(
                packet.nodes[paint].children.as_ref(),
                &[VarInt(named_nodes["block"].0 as i32)]
            );
            let (warp, _) = named_nodes["warp"];
            let warp_has_child = |name: &str| {
                named_nodes.get(name).is_some_and(|&(index, _)| {
                    packet.nodes[warp].children.contains(&VarInt(index as i32))
                })
            };
            assert!(warp_has_child("list"));
            assert_eq!(warp_has_child("set"), permitted);
            assert_eq!(named_nodes.contains_key("set"), permitted);
            assert_eq!(named_nodes.contains_key("destination"), permitted);
            assert_eq!(named_nodes["w"].1, Some(warp));
            assert_eq!(named_nodes["run"].1, Some(root));
            assert_eq!(named_nodes["cycle"].1, None);
            let (target, _) = named_nodes["target"];
            assert_eq!(named_nodes["only"].1, Some(target));
            assert_eq!(
                packet.nodes[target].children.as_ref(),
                &[VarInt(named_nodes["value"].0 as i32)]
            );
            assert!(!warp_has_child("target"));
            assert_eq!(
                named_nodes["shortcut"].1,
                named_nodes.get("set").map(|node| node.0)
            );

            let bedrock = build_bedrock_commands_packet(player, &server, &dispatcher);
            let params = |name: &str| {
                bedrock
                    .commands
                    .iter()
                    .find(|cmd| cmd.name == name)
                    .map(|cmd| &cmd.overloads[0].parameter_data)
            };
            let shortcut = params("shortcut").ok_or("Missing shortcut")?;
            assert_eq!(
                shortcut.first().map(|p| p.name.as_str()),
                permitted.then_some("destination")
            );
            assert_eq!(
                params("only")
                    .ok_or("Missing redirect")?
                    .first()
                    .map(|p| p.name.as_str()),
                Some("value")
            );

            let client = player.client.java().ok_or("No Java client")?;
            client.close();
            client.await_tasks().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn bedrock_command_packet_omits_denied_overloads_and_enums()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, denied, _denied_peer) = test_server_and_player()?;
        let (allowed, _allowed_peer) = test_player(&server)?;
        server
            .permission_manager
            .set_permission(allowed.gameprofile.id, "test:manage", true);
        let mut dispatcher = CommandDispatcher::default();
        let checks = Arc::new(AtomicUsize::new(0));
        let counter = checks.clone();
        dispatcher.register_with_aliases(
            command("//warp", "Warp commands")
                .then(
                    literal("list")
                        .requires(move |_: &crate::command::CommandSource| {
                            counter.fetch_add(1, Ordering::Relaxed);
                            true
                        })
                        .executes(NoopExecutor),
                )
                .then(
                    literal("set")
                        .requires("test:manage")
                        .then(literal("destination").executes(NoopExecutor)),
                ),
            &["w", "travel"],
        );

        for (player, permitted) in [(&denied, false), (&allowed, true)] {
            let packet = build_bedrock_commands_packet(player, &server, &dispatcher);
            assert_eq!(checks.swap(0, Ordering::Relaxed), 1);
            assert_eq!(packet.commands.len(), 3);
            for warp in &packet.commands {
                assert!(matches!(warp.name.as_str(), "/warp" | "w" | "travel"));
                assert_eq!(warp.description, "Warp commands");
                let mut overloads: Vec<Vec<_>> = warp
                    .overloads
                    .iter()
                    .map(|overload| {
                        overload
                            .parameter_data
                            .iter()
                            .map(|param| param.name.as_str())
                            .collect()
                    })
                    .collect();
                overloads.sort_unstable();
                let expected = if permitted {
                    vec![vec!["list"], vec!["set", "destination"]]
                } else {
                    vec![vec!["list"]]
                };
                assert_eq!(overloads, expected);
            }
            for name in ["set", "destination"] {
                assert_eq!(
                    packet.enum_values.iter().any(|value| value == name),
                    permitted
                );
            }

            let client = player.client.java().ok_or("No Java client")?;
            client.close();
            client.await_tasks().await;
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn command_preprocess_event_can_cancel_or_rewrite_commands()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, _peer) = test_server_and_player()?;

        let executions = Arc::new(AtomicUsize::new(0));
        server.command_dispatcher.rcu(|dispatcher| {
            let mut next = (**dispatcher).clone();
            next.register(
                command("counted_cmd", "counted").executes(CountingExecutor(executions.clone())),
            );
            next.register(
                command("blocked_cmd", "blocked").executes(CountingExecutor(executions.clone())),
            );
            Arc::new(next)
        });

        server.plugin_manager.register_blocking(
            Arc::new(CommandPreprocessHandler),
            EventPriority::Normal,
            None,
        );

        let client = player.client.java().ok_or("No Java client")?;
        client
            .handle_chat_command(
                &player,
                &server,
                &SChatCommand {
                    command: "blocked_cmd",
                },
            )
            .await;
        assert_eq!(executions.load(Ordering::SeqCst), 0);

        client
            .handle_chat_command(
                &player,
                &server,
                &SChatCommand {
                    command: "alias_cmd",
                },
            )
            .await;
        assert_eq!(executions.load(Ordering::SeqCst), 1);

        client.close();
        client.await_tasks().await;
        Ok(())
    }
}
