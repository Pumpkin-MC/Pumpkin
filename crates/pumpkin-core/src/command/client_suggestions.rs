use pumpkin_protocol::{
    bedrock::client::CommandPermissionLevel,
    codec::var_int::VarInt,
    java::client::play::{
        ArgumentType, CCommands, ProtoNode, ProtoNodeType, StringProtoArgBehavior,
    },
    packet::Packet,
};
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::command::node::{
    attached::{AttachedNode, NodeId},
    dispatcher::{CommandDispatcher, NodeAccess},
    tree::{ROOT_NODE_ID, Tree},
};
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::plugin::player::player_command_send::PlayerCommandSendEvent;
use crate::server::Server;
use pumpkin_protocol::bedrock::client::available_commands::{
    CAvailableCommands, CommandData, EnumData, OverloadData, ParamData, arg_flags, arg_types,
};

fn filter_sent_commands<'a>(
    player: &Arc<Player>,
    server: &Arc<Server>,
    names: impl Iterator<Item = &'a str>,
) -> Option<FxHashSet<String>> {
    if !server
        .plugin_manager
        .has_handlers::<PlayerCommandSendEvent>()
    {
        return None;
    }
    let mut event = PlayerCommandSendEvent::new(player.clone(), names.map(str::to_owned).collect());
    event = server.plugin_manager.fire_blocking(server, event);
    Some(event.commands.into_iter().collect())
}

fn wire_literal_name(literal: &str) -> &str {
    if literal.starts_with("//") {
        &literal[1..]
    } else {
        literal
    }
}

/// Sends the player's visible commands in the format used by their client.
pub fn send_commands(player: &Arc<Player>, server: &Arc<Server>) {
    // Reserve first so an older snapshot cannot supersede a newer refresh.
    let revision = player.begin_command_refresh();
    let dispatcher = server.command_dispatcher.load();
    let if_current = || {
        // A filter can change the tree during encoding. That edit schedules another refresh.
        if !server.command_dispatcher.is_current(&dispatcher) {
            return None;
        }
        player.guard_command_refresh(revision)
    };
    match player.client.as_ref() {
        ClientPlatform::Java(client) => {
            let packet = java_commands(player, server, &dispatcher);
            if let Ok(data) = client.serialize_packet(&packet)
                && let Some(_guard) = if_current()
            {
                // Java packet observers run on the writer and can trigger another refresh.
                let player = Arc::downgrade(player);
                client.try_enqueue_packet_data_if(data, move || {
                    player
                        .upgrade()
                        .is_some_and(|p| p.guard_command_refresh(revision).is_some())
                });
            }
        }
        ClientPlatform::Bedrock(client) => {
            let packet = bedrock_commands(player, server, &dispatcher);
            if let Ok(data) = client.serialize_packet(&packet) {
                client.try_enqueue_packet_data_filtering(
                    data,
                    |_| if_current(),
                    |extra| {
                        let stale = crate::net::bedrock::split_raw_packet(&extra)
                            .is_some_and(|(id, _)| i32::from(id) == CAvailableCommands::PACKET_ID);
                        (!stale).then_some(extra)
                    },
                );
            }
        }
        ClientPlatform::SimulatedPlayer(_) => {}
    }
}

// An automatic /set alias and its //set primary share one wire name.
fn visible_wire_root(dispatcher: &CommandDispatcher, literal: &str) -> bool {
    if !literal.starts_with('/') {
        return true;
    }
    let wire = wire_literal_name(literal);
    if let Some(primary) = dispatcher.alias_target(wire)
        && primary.strip_prefix('/') == Some(wire)
    {
        return literal == primary;
    }
    literal == wire || dispatcher.tree.get(wire).is_none()
}

// Filters can hide a primary and keep its alias, but cannot add unauthorized names.
fn visible_roots<'a>(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &'a CommandDispatcher,
    access: impl Fn(NodeId) -> NodeAccess,
) -> Vec<(NodeId, &'a str)> {
    let mut roots = Vec::new();
    for &id in dispatcher.tree[ROOT_NODE_ID].children_ref().values() {
        let literal = match &dispatcher.tree[id] {
            AttachedNode::Command(cmd) => &cmd.meta.literal,
            AttachedNode::Literal(lit) => &lit.meta.literal,
            _ => continue,
        };
        if visible_wire_root(dispatcher, literal) && access(id).is_visible() {
            roots.push((id, wire_literal_name(literal)));
        }
    }
    if let Some(allowed) = filter_sent_commands(player, server, roots.iter().map(|&(_, name)| name))
    {
        roots.retain(|(_, name)| allowed.contains(*name));
    }
    roots
}

fn java_commands<'a>(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &'a CommandDispatcher,
) -> CCommands<'a> {
    let tree = &dispatcher.tree;
    let source = player.get_command_source(server);
    let access = dispatcher.cached_access(&source);
    let roots = visible_roots(player, server, dispatcher, &access);
    let mut indices = vec![None; tree.len()];
    indices[ROOT_NODE_ID.0.get() - 1] = Some(0);
    let mut nodes = vec![(ROOT_NODE_ID, None)];
    let mut pending: Vec<_> = roots.iter().map(|&(id, _)| id).collect();
    while let Some(id) = pending.pop() {
        let first_in_chain = nodes.len();
        let mut previous: Option<usize> = None;
        let mut next = Some(id);
        while let Some(id) = next {
            if let Some(index) = indices[id.0.get() - 1] {
                // The Java client accepts redirects back to an ancestor, but rejects
                // cycles made entirely of redirect edges.
                if let Some(previous) = previous
                    && index < first_in_chain
                {
                    nodes[previous].1 = Some(index);
                }
                break;
            }
            let permitted = access(id);
            if !permitted.is_visible() {
                break;
            }

            let index = nodes.len();
            indices[id.0.get() - 1] = Some(index);
            nodes.push((id, None));
            if let Some(previous) = previous {
                nodes[previous].1 = Some(index);
            }
            previous = Some(index);
            if permitted == NodeAccess::Direct {
                pending.extend(tree[id].children_ref().values().copied());
            }
            next = permitted.redirect_target();
        }
    }

    let proto_nodes = nodes
        .into_iter()
        .map(|(id, redirect)| {
            let node = &tree[id];
            let wire_id = |id: NodeId| indices[id.0.get() - 1].map(|index| VarInt(index as i32));
            let children = if id == ROOT_NODE_ID {
                roots.iter().filter_map(|&(id, _)| wire_id(id)).collect()
            } else if access(id) == NodeAccess::Direct {
                node.children_ref()
                    .values()
                    .copied()
                    .filter_map(wire_id)
                    .collect()
            } else {
                Box::default()
            };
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
        AttachedNode::Argument(argument) => ProtoNodeType::Argument {
            name: &argument.meta.name,
            is_executable,
            parser: argument.client_parser(),
            override_suggestion_type: argument.client_suggestions(),
            redirect_target,
            restricted: false,
        },
    }
}

struct BuilderContext<'a> {
    access: &'a dyn Fn(NodeId) -> NodeAccess,
    enum_values: &'a mut Vec<String>,
    enums: &'a mut Vec<EnumData>,
}

fn bedrock_commands(
    player: &Arc<Player>,
    server: &Arc<Server>,
    dispatcher: &CommandDispatcher,
) -> CAvailableCommands {
    let mut enum_values = Vec::new();
    let mut enums = Vec::new();
    let mut commands: Vec<CommandData> = Vec::new();
    let mut encoded = FxHashMap::default();
    let tree = &dispatcher.tree;
    let source = player.get_command_source(server);
    let access = dispatcher.cached_access(&source);
    let mut ctx = BuilderContext {
        access: &access,
        enum_values: &mut enum_values,
        enums: &mut enums,
    };
    for (id, name) in visible_roots(player, server, dispatcher, &access) {
        // Aliases share argument paths. A redirect's zero-argument form belongs to the source.
        let key = (
            access(id).redirect_target().unwrap_or(id),
            tree[id].command().is_some(),
        );
        let overloads = if let Some(&index) = encoded.get(&key) {
            let command: &CommandData = &commands[index];
            command
                .overloads
                .iter()
                .map(|overload| OverloadData {
                    is_chaining: overload.is_chaining,
                    parameter_data: overload.parameter_data.clone(),
                })
                .collect()
        } else {
            let overloads = build_overloads_from_attached_nodes(tree, id, &mut ctx);
            if overloads.is_empty() {
                continue;
            }
            encoded.insert(key, commands.len());
            overloads
        };
        commands.push(CommandData {
            name: name.to_string(),
            description: match &tree[id] {
                AttachedNode::Command(cmd) => cmd.meta.description.to_string(),
                _ => String::new(),
            },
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

#[derive(Default)]
struct Overloads {
    entries: Vec<OverloadData>,
    filtered: bool,
    has_redirect: bool,
}

fn build_overloads_from_attached_nodes(
    tree: &Tree,
    root: NodeId,
    ctx: &mut BuilderContext,
) -> Vec<OverloadData> {
    let mut overloads = Overloads::default();
    let empty = || OverloadData {
        is_chaining: false,
        parameter_data: Vec::new(),
    };
    if tree[root].command().is_some() {
        overloads.entries.push(empty());
    }
    // A filtered primary still supplies its alias's parameters.
    let parent = match (ctx.access)(root) {
        NodeAccess::Direct => root,
        NodeAccess::Redirect { target, .. } => target,
        NodeAccess::ExecuteOnly => return overloads.entries,
        NodeAccess::Hidden => return Vec::new(),
    };
    collect_overloads_from_attached(tree, parent, &[], &mut overloads, ctx);
    // Keep placeholders and redirects such as `execute run` when no overload was encoded.
    if overloads.entries.is_empty() && (!overloads.filtered || overloads.has_redirect) {
        overloads.entries.push(empty());
    }
    overloads.entries
}

fn collect_overloads_from_attached(
    tree: &Tree,
    parent: NodeId,
    current_params: &[ParamData],
    overloads: &mut Overloads,
    ctx: &mut BuilderContext,
) {
    for &child_id in tree[parent].children_ref().values() {
        let access = (ctx.access)(child_id);
        if !access.is_visible() {
            overloads.filtered = true;
            continue;
        }
        let node = &tree[child_id];

        let (name, parse_symbol) = match node {
            AttachedNode::Literal(lit) => {
                let name = lit.meta.literal.as_ref();
                let enum_idx = ensure_command_enum(
                    ctx.enums,
                    ctx.enum_values,
                    &format!("SubCommand_{name}"),
                    &[name.to_owned()],
                );
                (
                    name,
                    arg_flags::ARG_FLAG_VALID | arg_flags::ARG_FLAG_ENUM | enum_idx as u32,
                )
            }
            AttachedNode::Argument(arg) => {
                let parse_symbol = if let Some(choices) = arg.client_choices() {
                    let index = ensure_command_enum(
                        ctx.enums,
                        ctx.enum_values,
                        &format!("Choices_{}", child_id.0),
                        choices,
                    );
                    arg_flags::ARG_FLAG_VALID | arg_flags::ARG_FLAG_ENUM | index as u32
                } else {
                    bedrock_param_type(&arg.client_parser())
                };
                (arg.meta.name.as_ref(), parse_symbol)
            }
            AttachedNode::Root(_) | AttachedNode::Command(_) => continue,
        };
        let mut params = current_params.to_vec();
        params.push(ParamData {
            name: name.to_owned(),
            parse_symbol,
            is_optional: false,
            options: 0,
        });
        if node.command().is_some() {
            overloads.entries.push(OverloadData {
                is_chaining: false,
                parameter_data: params.clone(),
            });
        }
        match access {
            NodeAccess::Direct => {
                collect_overloads_from_attached(tree, child_id, &params, overloads, ctx);
            }
            NodeAccess::Redirect { .. } => overloads.has_redirect = true,
            NodeAccess::Hidden | NodeAccess::ExecuteOnly => {}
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

    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        RawPacket,
        bedrock::client::{CSetDifficulty, available_commands::CAvailableCommands},
        java::{
            client::play::{CCommands, CKeepAlive, ProtoNodeType},
            packet_decoder::TCPNetworkDecoder,
            server::play::SChatCommand,
        },
        packet::{MultiVersionJavaPacket, Packet},
        ser::NetworkReadExt,
    };
    use pumpkin_util::GameMode;
    use uuid::Uuid;

    use super::{VarInt, send_commands};
    use crate::{
        command::{
            argument_builder::{ArgumentBuilder, argument, command, literal},
            argument_types::core::string::StringArgumentType,
            context::command_context::CommandContext,
            node::{
                CommandExecutor, CommandExecutorResult, Redirection, dispatcher::CommandDispatcher,
            },
        },
        entity::{ai::test_support, player::Player},
        net::{
            ClientPlatform, GameProfile, PlayerConfig,
            bedrock::{
                nethernet::{test_client, test_packets},
                split_raw_packet,
            },
            java::JavaClient,
        },
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            player::{
                player_command_preprocess::PlayerCommandPreprocessEvent,
                player_command_send::PlayerCommandSendEvent,
            },
            server::packet::PacketSentEvent,
        },
        server::Server,
    };
    use pumpkin_command::node::registration::CommandScope;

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

    #[derive(Default)]
    struct CommandFilterHandler {
        seen: Mutex<Vec<String>>,
    }

    impl EventRwHandler<PlayerCommandSendEvent> for CommandFilterHandler {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerCommandSendEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                *self.seen.lock().unwrap() = event.commands.clone();
                event.commands.retain(|cmd| cmd == "allowed_cmd");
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

    fn test_player(server: &Server, client: ClientPlatform) -> Arc<Player> {
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let profile = GameProfile {
            id: Uuid::new_v4(),
            name: "CmdEventTest".into(),
            properties: arc_swap::ArcSwap::default(),
            profile_actions: None,
        };
        Arc::new(Player::new(
            Arc::new(client),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ))
    }

    fn test_server_and_player()
    -> Result<(TestServer, Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
        let server = TestServer::with_plugin_loaders(vec![]);
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "CmdEventTest")?;
        Ok((server, player, peer))
    }

    const COMMAND_MARKER: i64 = i64::MIN;

    async fn read_java_refreshes(
        client: &JavaClient,
        peer: tokio::io::DuplexStream,
    ) -> Result<Vec<RawPacket>, Box<dyn std::error::Error>> {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets = test_support::read_java_packets_through_marker(
            &mut decoder,
            CURRENT_MC_VERSION,
            COMMAND_MARKER,
        )
        .await;
        client.clear_player();
        client.close();
        client.await_tasks().await;
        packets
    }

    // Retirement changes the tree without starting a nested refresh.
    struct RetireDuringFilter(Arc<CommandScope>);

    impl EventRwHandler<PlayerCommandSendEvent> for RetireDuringFilter {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerCommandSendEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.commands.iter().any(|name| name == "shortcut") {
                    assert!(server.command_dispatcher.close(&self.0).is_some());
                }
            })
        }
    }

    fn retire_between_listing_and_encoding(player: &Arc<Player>, server: &Arc<Server>) {
        let scope = Arc::new(CommandScope::new("test"));
        let node = command("obsolete", "")
            .then(literal("old").executes(NoopExecutor))
            .build();
        server
            .command_dispatcher
            .register(&scope, &node, &["shortcut".into()], None)
            .unwrap();
        server.plugin_manager.register_blocking(
            Arc::new(RetireDuringFilter(scope)),
            EventPriority::Normal,
            None,
        );
        assert!(server.command_dispatcher.take_refresh());
        send_commands(player, server);
        assert!(server.command_dispatcher.take_refresh());
        send_commands(player, server);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn java_discards_commands_retired_during_filtering()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, peer) = test_server_and_player()?;
        retire_between_listing_and_encoding(&player, &server);
        let client = player.client.java().ok_or("No Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(COMMAND_MARKER)));
        let packets = read_java_refreshes(client, peer).await?;
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].id, CCommands::to_id(CURRENT_MC_VERSION));
        assert!(!contains_name(&packets[0].payload, "shortcut"));
        assert!(!contains_name(&packets[0].payload, "obsolete"));
        Ok(())
    }

    #[test]
    fn bedrock_discards_commands_retired_during_filtering() -> Result<(), Box<dyn std::error::Error>>
    {
        let server = TestServer::with_plugin_loaders(vec![]);
        server.runtime.block_on(async {
            let client = test_client(&server).await?;
            let player = test_player(&server, ClientPlatform::Bedrock(client.clone()));
            retire_between_listing_and_encoding(&player, &server);
            let packets = test_packets(&client).await;
            assert_eq!(packets.len(), 1);
            let (id, payload) = split_raw_packet(&packets[0]).ok_or("Missing commands")?;
            assert_eq!(i32::from(id), CAvailableCommands::PACKET_ID);
            assert!(!contains_name(&payload, "shortcut"));
            assert!(!contains_name(&payload, "obsolete"));
            Ok(())
        })
    }

    struct RefreshOnPacket(Arc<CommandScope>);

    impl EventRwHandler<PacketSentEvent> for RefreshOnPacket {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !contains_name(&event.payload, "obsolete") {
                    return;
                }
                assert!(server.command_dispatcher.unregister(&self.0, "obsolete"));
                server.register_test_command(command("fresh", "").executes(NoopExecutor));
                send_commands(&event.player, server);
                if let Some(client) = event.player.client.java() {
                    // The marker must follow the nested refresh on the writer queue.
                    assert!(client.try_send_packet(&CKeepAlive::new(COMMAND_MARKER)));
                } else {
                    event
                        .extra_packets
                        .push((event.packet_id, event.payload.clone()));
                    event
                        .extra_packets
                        .push((CSetDifficulty::PACKET_ID, bytes::Bytes::from_static(&[2])));
                }
            })
        }
    }

    fn contains_name(payload: &[u8], name: &str) -> bool {
        // Both editions prefix these short names with a one-byte length.
        payload
            .windows(name.len() + 1)
            .any(|field| usize::from(field[0]) == name.len() && &field[1..] == name.as_bytes())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_promotion_does_not_overwrite_a_newer_demotion()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::entity::EntityStatus;
        use pumpkin_protocol::java::client::play::CEntityStatus;
        use pumpkin_util::PermissionLvl;

        struct DemoteDuringFilter;

        impl EventRwHandler<PlayerCommandSendEvent> for DemoteDuringFilter {
            fn handle<'a>(
                &'a self,
                server: &'a Arc<Server>,
                event: &'a mut PlayerCommandSendEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    event.commands.retain(|name| name == "admin");
                    if event.player.permission_lvl.load() == PermissionLvl::Four {
                        assert_eq!(event.commands, ["admin"]);
                        // Complete the demotion while the promotion's filter is still running.
                        let player = event.player.clone();
                        let server = server.clone();
                        let demote = tokio::task::spawn_blocking(move || {
                            player.set_permission_lvl(&server, PermissionLvl::Zero);
                        });
                        tokio::time::timeout(Duration::from_secs(5), demote)
                            .await
                            .unwrap()
                            .unwrap();
                    }
                })
            }
        }

        let (server, player, peer) = test_server_and_player()?;
        server.register_test_command(command("admin", "").requires("minecraft:command.op"));
        server.plugin_manager.register_blocking(
            Arc::new(DemoteDuringFilter),
            EventPriority::Normal,
            None,
        );
        player.set_permission_lvl(&server, PermissionLvl::Four);
        let client = player.client.java().ok_or("No Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(COMMAND_MARKER)));
        let packets = read_java_refreshes(client, peer).await?;
        assert_eq!(packets.len(), 3);
        for (packet, status) in packets.iter().zip([
            EntityStatus::PermissionLevelOwners,
            EntityStatus::PermissionLevelAll,
        ]) {
            assert_eq!(packet.id, CEntityStatus::to_id(CURRENT_MC_VERSION));
            assert_eq!(packet.payload.last(), Some(&(status as u8)));
        }
        assert_eq!(packets[2].id, CCommands::to_id(CURRENT_MC_VERSION));
        let mut payload = packets[2].payload.as_ref();
        assert!(payload.get_var_int()?.0 > 0);
        assert_eq!(payload.get_u8()?, 0);
        // The filter only allows admin, so a demoted player has no visible roots.
        assert_eq!(payload.get_var_int()?.0, 0);
        Ok(())
    }

    #[test]
    fn bedrock_demotion_during_ability_send_supersedes_promotion()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_protocol::bedrock::client::{
            PlayerPermissionLevel, update_abilities::CUpdateAbilities,
        };
        use pumpkin_util::PermissionLvl;

        struct DemoteOnAbilities;

        impl EventRwHandler<PacketSentEvent> for DemoteOnAbilities {
            fn handle<'a>(
                &'a self,
                server: &'a Arc<Server>,
                event: &'a mut PacketSentEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.packet_id == CUpdateAbilities::PACKET_ID
                        && event.player.permission_lvl.load() == PermissionLvl::Four
                    {
                        event.player.set_permission_lvl(server, PermissionLvl::Zero);
                        event
                            .extra_packets
                            .push((event.packet_id, event.payload.clone()));
                    }
                })
            }
        }

        let server = TestServer::with_plugin_loaders(vec![]);
        server.runtime.block_on(async {
            let client = test_client(&server).await?;
            let player = test_player(&server, ClientPlatform::Bedrock(client.clone()));
            player.client.set_player(player.clone());
            server.plugin_manager.register_blocking(
                Arc::new(DemoteOnAbilities),
                EventPriority::Normal,
                None,
            );
            player.set_permission_lvl(&server, PermissionLvl::Four);
            client.clear_player();

            let permissions: Vec<_> = test_packets(&client)
                .await
                .iter()
                .filter_map(split_raw_packet)
                .filter(|(id, _)| i32::from(*id) == CUpdateAbilities::PACKET_ID)
                .map(|(_, payload)| payload[size_of::<i64>()])
                .collect();
            assert_eq!(permissions, [PlayerPermissionLevel::Member as u8]);
            Ok(())
        })
    }

    fn send_with_packet_refresh(player: &Arc<Player>, server: &Arc<Server>) {
        let scope = server.register_test_command(command("obsolete", "").executes(NoopExecutor));
        server.plugin_manager.register_blocking(
            Arc::new(RefreshOnPacket(scope)),
            EventPriority::Normal,
            None,
        );
        send_commands(player, server);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn java_writer_discards_commands_superseded_by_packet_handler()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, peer) = test_server_and_player()?;
        let client = player.client.java().ok_or("No Java client")?;
        send_with_packet_refresh(&player, &server);
        let packets = read_java_refreshes(client, peer).await?;
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].id, CCommands::to_id(CURRENT_MC_VERSION));
        assert!(contains_name(&packets[0].payload, "fresh"));
        Ok(())
    }

    #[test]
    fn bedrock_refresh_during_packet_send_keeps_unrelated_extras()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::with_plugin_loaders(vec![]);
        server.runtime.block_on(async {
            let client = test_client(&server).await?;
            let player = test_player(&server, ClientPlatform::Bedrock(client.clone()));
            player.client.set_player(player.clone());
            send_with_packet_refresh(&player, &server);
            client.clear_player();

            let packets = test_packets(&client).await;
            assert_eq!(packets.len(), 2);
            let (id, payload) = split_raw_packet(&packets[0]).ok_or("Missing commands")?;
            assert_eq!(i32::from(id), CAvailableCommands::PACKET_ID);
            assert!(contains_name(&payload, "fresh"));
            let (id, payload) = split_raw_packet(&packets[1]).ok_or("Missing difficulty")?;
            assert_eq!(i32::from(id), CSetDifficulty::PACKET_ID);
            assert_eq!(payload.as_ref(), &[2]);
            Ok(())
        })
    }

    #[test]
    fn client_redirects_respect_ancestors_without_hiding_local_executors() {
        use pumpkin_util::PermissionLvl;

        let server = TestServer::new();
        let player = test_player(&server, ClientPlatform::simulated_player(false));
        let mut dispatcher = CommandDispatcher::default();
        let nested = literal("manage")
            .then(literal("run").executes(NoopExecutor))
            .build();
        let target = nested.owned.global_id;
        dispatcher.register(
            command("admin", "")
                .requires("minecraft:command.op")
                .then(nested),
        );
        dispatcher.register_with_aliases(command("via", "").redirect(target), &["alias"]);
        dispatcher.register(command("local", "").executes(NoopExecutor).redirect(target));
        dispatcher.register(command("local", "").then(literal("keep").executes(NoopExecutor)));

        for (level, disabled, permitted) in [
            (PermissionLvl::Zero, false, false),
            (PermissionLvl::Four, false, true),
            (PermissionLvl::Four, true, false),
        ] {
            player.permission_lvl.store(level);
            if disabled {
                dispatcher.disable_command("admin");
            }
            let java = super::java_commands(&player, &server, &dispatcher);
            let roots = &java.nodes[java.root_node_index.0 as usize].children;
            let bedrock = super::bedrock_commands(&player, &server, &dispatcher);
            for name in ["via", "alias", "local"] {
                let visible = permitted || name == "local";
                let node = roots.iter().map(|id| &java.nodes[id.0 as usize])
                    .find(|node| matches!(node.node_type, ProtoNodeType::Literal { name: literal, .. } if literal == name));
                assert_eq!(node.is_some(), visible);
                if let Some(node) = node {
                    assert!(
                        matches!(node.node_type, ProtoNodeType::Literal { redirect_target, restricted: false, .. } if redirect_target.is_some() == permitted)
                    );
                    assert!(node.children.is_empty());
                }
                let command = bedrock.commands.iter().find(|c| c.name == name);
                assert_eq!(command.is_some(), visible);
                if let Some(command) = command {
                    let overloads = &command.overloads;
                    assert_eq!(
                        overloads.iter().any(|o| o.parameter_data.is_empty()),
                        name == "local"
                    );
                    assert_eq!(
                        overloads
                            .iter()
                            .any(|o| matches!(o.parameter_data.as_slice(), [p] if p.name == "run")),
                        permitted
                    );
                }
            }
        }
    }

    #[test]
    fn bedrock_omits_commands_with_only_filtered_overloads() {
        let server = TestServer::new();
        let player = test_player(&server, ClientPlatform::simulated_player(false));
        let mut dispatcher = CommandDispatcher::default();
        let admin = || {
            literal("admin")
                .requires("minecraft:command.op")
                .executes(NoopExecutor)
        };
        dispatcher.register_with_aliases(command("shop", "").then(admin()), &["store"]);
        dispatcher.register(command("nested", "").then(literal("manage").then(admin())));
        dispatcher.register(command("open", "").executes(NoopExecutor).then(admin()));
        dispatcher.register(
            command("chain", "")
                .then(literal("run").redirect(Redirection::Root))
                .then(admin()),
        );
        dispatcher.register(command("group", "").then(literal("section")));
        dispatcher.register(command("placeholder", ""));

        let packet = super::bedrock_commands(&player, &server, &dispatcher);
        let mut names = Vec::new();
        for command in packet.commands {
            assert_eq!(command.overloads.len(), 1);
            assert!(command.overloads[0].parameter_data.is_empty());
            names.push(command.name);
        }
        names.sort_unstable();
        assert_eq!(names, ["chain", "group", "open", "placeholder"]);
    }

    #[test]
    fn command_send_event_filters_roots_and_preserves_alias_arguments() {
        let server = TestServer::with_plugin_loaders(vec![]);
        let player = test_player(&server, ClientPlatform::simulated_player(false));
        let scope = server.register_test_command(command("obsolete", ""));
        let current = &server.command_dispatcher;
        let owner = Arc::new(CommandScope::new("demo"));
        current
            .register(
                &owner,
                &command("hidden_cmd", "hidden")
                    .then(literal("run").executes(NoopExecutor))
                    .then(
                        literal("admin")
                            .requires("minecraft:command.op")
                            .executes(NoopExecutor),
                    )
                    .build(),
                &["allowed_cmd".into()],
                None,
            )
            .unwrap();
        server.register_test_command(
            command("op_only_cmd", "op")
                .requires("minecraft:command.op")
                .executes(NoopExecutor),
        );

        // Removing the earlier node shifts both the alias and its target.
        assert!(current.close(&scope).is_some());
        let filter = Arc::new(CommandFilterHandler::default());
        server
            .plugin_manager
            .register_blocking(filter.clone(), EventPriority::Normal, None);
        let snapshot = current.load();
        let java = super::java_commands(&player, &server, &snapshot);
        let mut names = std::mem::take(&mut *filter.seen.lock().unwrap());
        names.retain(|name| name.ends_with("_cmd"));
        names.sort_unstable();
        assert_eq!(names, ["allowed_cmd", "hidden_cmd"]);

        let [alias] = java.nodes[java.root_node_index.0 as usize]
            .children
            .as_ref()
        else {
            panic!("only the alias should be visible");
        };
        let ProtoNodeType::Literal {
            name: "allowed_cmd",
            redirect_target: Some(target),
            restricted: false,
            ..
        } = java.nodes[alias.0 as usize].node_type
        else {
            panic!("expected a usable alias redirect");
        };
        let primary = &java.nodes[target as usize];
        assert!(matches!(
            primary.node_type,
            ProtoNodeType::Literal {
                name: "hidden_cmd",
                restricted: false,
                ..
            }
        ));
        let [child] = primary.children.as_ref() else {
            panic!("only the permitted subcommand should be reachable");
        };
        assert!(matches!(
            java.nodes[child.0 as usize].node_type,
            ProtoNodeType::Literal {
                name: "run",
                is_executable: true,
                restricted: false,
                ..
            }
        ));

        let bedrock = super::bedrock_commands(&player, &server, &snapshot);
        assert_eq!(bedrock.commands.len(), 1);
        let alias = &bedrock.commands[0];
        assert_eq!(alias.name, "allowed_cmd");
        assert_eq!(alias.overloads.len(), 1);
        let params = &alias.overloads[0].parameter_data;
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].name, "run");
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

    #[test]
    fn command_packets_omit_denied_nodes_and_resolve_redirects()
    -> Result<(), Box<dyn std::error::Error>> {
        let server = TestServer::new();
        let denied = test_player(&server, ClientPlatform::simulated_player(false));
        let allowed = test_player(&server, ClientPlatform::simulated_player(false));
        server
            .permission_manager
            .set_permission(allowed.gameprofile.id, "test:manage", true);

        let dispatcher = dispatcher_with_redirects()?;
        for (player, permitted) in [(&denied, false), (&allowed, true)] {
            let packet = super::java_commands(player, &server, &dispatcher);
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
            assert_eq!(named_nodes.contains_key("shortcut"), permitted);
            if permitted {
                assert_eq!(named_nodes["shortcut"].1, Some(named_nodes["set"].0));
            }

            let bedrock = super::bedrock_commands(player, &server, &dispatcher);
            let params = |name: &str| {
                bedrock
                    .commands
                    .iter()
                    .find(|cmd| cmd.name == name)
                    .map(|cmd| &cmd.overloads[0].parameter_data)
            };
            assert_eq!(params("shortcut").is_some(), permitted);
            assert_eq!(
                params("shortcut")
                    .and_then(|params| params.first())
                    .map(|p| p.name.as_str()),
                permitted.then_some("destination")
            );
            assert_eq!(
                params("only")
                    .ok_or("Missing redirect")?
                    .first()
                    .map(|p| p.name.as_str()),
                Some("value")
            );
        }
        Ok(())
    }

    #[test]
    fn bedrock_command_packet_omits_denied_overloads_and_enums() {
        let server = TestServer::new();
        let denied = test_player(&server, ClientPlatform::simulated_player(false));
        let allowed = test_player(&server, ClientPlatform::simulated_player(false));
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
            let packet = super::bedrock_commands(player, &server, &dispatcher);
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
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn command_preprocess_event_can_cancel_or_rewrite_commands()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, _peer) = test_server_and_player()?;

        let executions = Arc::new(AtomicUsize::new(0));
        for name in ["counted_cmd", "blocked_cmd"] {
            server.register_test_command(
                command(name, "").executes(CountingExecutor(executions.clone())),
            );
        }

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

        client.clear_player();
        client.close();
        client.await_tasks().await;
        Ok(())
    }
}
