use pumpkin_protocol::{
    bedrock::client::CommandPermissionLevel,
    codec::var_int::VarInt,
    java::client::play::{
        ArgumentType, CCommands, ProtoNode, ProtoNodeType, StringProtoArgBehavior,
    },
    packet::Packet,
};
use std::sync::Arc;

use rustc_hash::FxHashSet;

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

/// Send the current command list for this player's edition and permissions.
pub fn send_commands(player: &Arc<Player>, server: &Arc<Server>) {
    let revision = player.begin_command_refresh();
    // Load only after reserving the revision, including on join and permission changes.
    let dispatcher = server.command_dispatcher.load();
    let if_current = || {
        // Retirement can happen between listing a root and encoding its edges.
        // The registry requests a fresh list on the next tick.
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
                // A packet observer on the writer can trigger a newer refresh too.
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

// Events may remove a visible name, but adding names cannot grant access.
// Check each alias independently of its primary's visibility.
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
        let shadowed = literal.starts_with("//") && dispatcher.tree.get(&literal[1..]).is_some();
        if !shadowed && access(id).is_visible() {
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
    let mut proto_nodes = Vec::with_capacity(dispatcher.tree.len());
    let source = &super::CommandSender::Player(player.clone()).into_source(server);
    let access = dispatcher.cached_access(source);
    let wire_id = |id: NodeId| VarInt((id.0.get() - 1) as i32);
    for (id, node) in dispatcher.tree.iter_with_ids() {
        let permitted = access(id);
        let children = if matches!(node, AttachedNode::Root(_)) {
            visible_roots(player, server, dispatcher, &access)
                .into_iter()
                .map(|(id, _)| wire_id(id))
                .collect()
        } else if matches!(permitted, NodeAccess::Hidden | NodeAccess::ExecuteOnly) {
            Box::default()
        } else {
            node.children_ref()
                .values()
                .copied()
                .filter(|&id| access(id).is_visible())
                .map(wire_id)
                .collect()
        };

        let redirect_target = permitted.redirect_target().map(|target| wire_id(target).0);
        let restricted = !permitted.is_visible();

        match node {
            AttachedNode::Root(_) => {
                proto_nodes.push(ProtoNode {
                    children,
                    node_type: ProtoNodeType::Root,
                });
            }
            AttachedNode::Literal(literal_attached_node) => {
                let name = wire_literal_name(&literal_attached_node.meta.literal);
                let node = ProtoNode {
                    children,
                    node_type: ProtoNodeType::Literal {
                        name,
                        is_executable: literal_attached_node.owned.command.is_some(),
                        redirect_target,
                        restricted,
                    },
                };
                proto_nodes.push(node);
            }
            AttachedNode::Command(command_attached_node) => {
                let name = wire_literal_name(&command_attached_node.meta.literal);
                let node = ProtoNode {
                    children,
                    node_type: ProtoNodeType::Literal {
                        name,
                        is_executable: command_attached_node.owned.command.is_some(),
                        redirect_target,
                        restricted,
                    },
                };
                proto_nodes.push(node);
            }
            AttachedNode::Argument(argument_attached_node) => {
                let node = ProtoNode {
                    children,
                    node_type: ProtoNodeType::Argument {
                        name: &argument_attached_node.meta.name,
                        is_executable: argument_attached_node.owned.command.is_some(),
                        parser: argument_attached_node.client_parser(),
                        override_suggestion_type: argument_attached_node.client_suggestions(),
                        redirect_target,
                        restricted,
                    },
                };
                proto_nodes.push(node);
            }
        }
    }

    let root_node_index = ROOT_NODE_ID.0.get() - 1;
    CCommands::new(proto_nodes.into(), VarInt(root_node_index as i32))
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
    let mut commands = Vec::new();
    let tree = &dispatcher.tree;
    let source = super::CommandSender::Player(player.clone()).into_source(server);
    let access = dispatcher.cached_access(&source);
    let mut ctx = BuilderContext {
        access: &access,
        enum_values: &mut enum_values,
        enums: &mut enums,
    };
    for (id, name) in visible_roots(player, server, dispatcher, &access) {
        let overloads = build_overloads_from_attached_nodes(tree, id, &mut ctx);
        if overloads.is_empty() {
            continue;
        }
        commands.push(CommandData {
            name: name.to_string(),
            description: String::new(),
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
    // Keep placeholders and visible redirects such as `execute run`, but never
    // turn a filtered subcommand into a zero-argument command.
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
            AttachedNode::Argument(arg) => (
                arg.meta.name.as_ref(),
                bedrock_param_type(&arg.client_parser()),
            ),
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

    use arc_swap::ArcSwap;
    use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        ConnectionState,
        bedrock::client::{CSetDifficulty, available_commands::CAvailableCommands},
        java::{
            client::play::{CCommands, CKeepAlive},
            packet_decoder::TCPNetworkDecoder,
            server::play::SChatCommand,
        },
        packet::{MultiVersionJavaPacket, Packet},
        ser::NetworkReadExt,
    };
    use pumpkin_util::GameMode;
    use uuid::Uuid;

    use super::send_commands;
    use crate::{
        command::{
            argument_builder::{ArgumentBuilder, command, literal},
            context::command_context::CommandContext,
            node::{CommandExecutor, CommandExecutorResult, dispatcher::CommandDispatcher},
        },
        data::VanillaData,
        entity::{ai::test_support::read_java_packets_through_marker, player::Player},
        net::{
            ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
            bedrock::{
                nethernet::{test_client, test_packets},
                split_raw_packet,
            },
            java::{JavaClient, pending::PendingConnection},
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

    fn test_server_and_profile() -> Result<(TestServer, GameProfile), Box<dyn std::error::Error>> {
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
        let server = TestServer::for_plugins(
            directory,
            Server::new(
                basic,
                advanced,
                TelemetryConfig::default(),
                VanillaData::default(),
                vec![],
            ),
        )?;
        let profile = GameProfile {
            id: Uuid::new_v4(),
            name: "CmdEventTest".into(),
            properties: ArcSwap::from_pointee(vec![]),
            profile_actions: None,
        };
        Ok((server, profile))
    }

    fn test_server_and_player()
    -> Result<(TestServer, Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
        let (server, profile) = test_server_and_profile()?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let (transport, peer) = tokio::io::duplex(65536);
        let (read, write) = tokio::io::split(transport);
        let pending = PendingConnection::from_transport(
            Box::new(read),
            Box::new(write),
            "127.0.0.1:25565".parse()?,
            0,
            PacketRateLimiter::new(false, 0.0, 0.0),
            Arc::downgrade(&server),
        );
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
        Ok((server, player, peer))
    }

    async fn test_bedrock_player(
        server: &Arc<Server>,
        profile: GameProfile,
    ) -> Result<Arc<Player>, Box<dyn std::error::Error>> {
        let client = test_client(server).await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        Ok(Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client)),
            profile,
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        )))
    }

    // A registry edit requests a refresh on the next tick, so there is no
    // nested send to supersede the packet currently under construction.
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
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets =
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, COMMAND_MARKER)
                .await?;
        client.close();
        client.await_tasks().await;
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].id, CCommands::to_id(CURRENT_MC_VERSION));
        assert!(!contains_name(&packets[0].payload, "shortcut"));
        assert!(!contains_name(&packets[0].payload, "obsolete"));
        Ok(())
    }

    #[test]
    fn bedrock_discards_commands_retired_during_filtering() -> Result<(), Box<dyn std::error::Error>>
    {
        let (server, profile) = test_server_and_profile()?;
        server.runtime.block_on(async {
            let player = test_bedrock_player(&server, profile).await?;
            let client = player.client.bedrock().ok_or("No Bedrock client")?;
            retire_between_listing_and_encoding(&player, &server);
            let packets = test_packets(client).await;
            assert_eq!(packets.len(), 1);
            let (id, payload) = split_raw_packet(&packets[0]).ok_or("Missing commands")?;
            assert_eq!(i32::from(id), CAvailableCommands::PACKET_ID);
            assert!(!contains_name(&payload, "shortcut"));
            assert!(!contains_name(&payload, "obsolete"));
            Ok(())
        })
    }

    struct Refresh(Arc<CommandScope>);

    impl Refresh {
        fn new(server: &Server) -> Arc<Self> {
            Arc::new(Self(server.register_test_command(
                command("obsolete", "").executes(NoopExecutor),
            )))
        }

        fn replace(&self, player: &Arc<Player>, server: &Arc<Server>) {
            assert!(server.command_dispatcher.unregister(&self.0, "obsolete"));
            server.register_test_command(command("fresh", "").executes(NoopExecutor));
            send_commands(player, server);
        }
    }

    impl EventRwHandler<PlayerCommandSendEvent> for Refresh {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerCommandSendEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.commands.iter().any(|name| name == "obsolete") {
                    self.replace(&event.player, server);
                }
            })
        }
    }

    impl EventRwHandler<PacketSentEvent> for Refresh {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !contains_name(&event.payload, "obsolete") {
                    return;
                }
                self.replace(&event.player, server);
                if let Some(client) = event.player.client.java() {
                    // Queue the marker from the writer, after the nested refresh.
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
        payload
            .windows(name.len())
            .any(|bytes| bytes == name.as_bytes())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn refresh_during_command_filter_discards_the_older_packet()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, peer) = test_server_and_player()?;
        server
            .plugin_manager
            .register_blocking::<PlayerCommandSendEvent, _>(
                Refresh::new(&server),
                EventPriority::Normal,
                None,
            );
        send_commands(&player, &server);

        let client = player.client.java().ok_or("No Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(COMMAND_MARKER)));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets =
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, COMMAND_MARKER)
                .await?;
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].id, CCommands::to_id(CURRENT_MC_VERSION));
        assert!(contains_name(&packets[0].payload, "fresh"));
        assert!(!contains_name(&packets[0].payload, "obsolete"));
        client.close();
        client.await_tasks().await;
        Ok(())
    }

    const COMMAND_MARKER: i64 = i64::MIN;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_promotion_does_not_overwrite_a_newer_demotion()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_data::entity::EntityStatus;
        use pumpkin_protocol::java::client::play::CEntityStatus;
        use pumpkin_util::PermissionLvl;
        use tokio::sync::Notify;

        #[derive(Default)]
        struct PausePromotion {
            entered: Notify,
            resume: Notify,
        }

        impl EventRwHandler<PlayerCommandSendEvent> for PausePromotion {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerCommandSendEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.commands.iter().any(|name| name == "admin") {
                        self.entered.notify_one();
                        // A failing assertion in the test must not strand a worker.
                        let _ =
                            tokio::time::timeout(Duration::from_secs(10), self.resume.notified())
                                .await;
                    }
                })
            }
        }

        let (server, player, peer) = test_server_and_player()?;
        server.register_test_command(command("admin", "").requires("minecraft:command.op"));
        let pause = Arc::new(PausePromotion::default());
        server
            .plugin_manager
            .register_blocking(pause.clone(), EventPriority::Normal, None);
        let promote = tokio::task::spawn_blocking({
            let (server, player) = (Arc::clone(&server), player.clone());
            move || player.set_permission_lvl(&server, PermissionLvl::Four)
        });
        tokio::time::timeout(Duration::from_secs(5), pause.entered.notified()).await?;
        player.set_permission_lvl(&server, PermissionLvl::Zero);
        pause.resume.notify_one();
        promote.await?;
        let client = player.client.java().ok_or("No Java client")?;
        assert!(client.try_send_packet(&CKeepAlive::new(COMMAND_MARKER)));
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets =
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, COMMAND_MARKER)
                .await;
        client.close();
        client.await_tasks().await;
        let packets = packets?;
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
        let tree = server.command_dispatcher.load();
        let admin = tree.tree.get("admin").unwrap();
        assert_eq!(payload.get_var_int()?.0 as usize, tree.tree.len());
        assert_eq!(payload.get_u8()?, 0);
        for _ in 0..payload.get_var_int()?.0 {
            assert_ne!(payload.get_var_int()?.0 as usize, admin.0.get() - 1);
        }
        Ok(())
    }

    fn send_with_packet_refresh(player: &Arc<Player>, server: &Arc<Server>) {
        player.client.set_player(player.clone());
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(
                Refresh::new(server),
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
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packets =
            read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, COMMAND_MARKER)
                .await;
        client.clear_player();
        client.close();
        client.await_tasks().await;

        let packets = packets?;
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].id, CCommands::to_id(CURRENT_MC_VERSION));
        assert!(contains_name(&packets[0].payload, "fresh"));
        Ok(())
    }

    #[test]
    fn bedrock_refresh_during_packet_send_keeps_unrelated_extras()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, profile) = test_server_and_profile()?;
        server.runtime.block_on(async {
            let player = test_bedrock_player(&server, profile).await?;
            let client = player.client.bedrock().ok_or("No Bedrock client")?;
            send_with_packet_refresh(&player, &server);
            client.clear_player();

            let packets = test_packets(client).await;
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

    #[tokio::test]
    async fn client_redirects_respect_ancestors_without_hiding_local_executors()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::ProtoNodeType;
        use pumpkin_util::PermissionLvl;

        let (server, player, _peer) = test_server_and_player()?;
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
                let index = dispatcher.tree.get(name).unwrap().0.get() - 1;
                assert_eq!(roots.iter().any(|id| id.0 as usize == index), visible);
                let ProtoNodeType::Literal {
                    redirect_target,
                    restricted,
                    ..
                } = &java.nodes[index].node_type
                else {
                    panic!("expected a literal");
                };
                assert_eq!(!restricted, visible);
                assert_eq!(redirect_target.is_some(), permitted);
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
        let client = player.client.java().ok_or("No Java client")?;
        client.close();
        client.await_tasks().await;
        Ok(())
    }

    #[tokio::test]
    async fn bedrock_omits_commands_with_only_filtered_overloads()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::command::argument_builder::Redirection;

        let (server, player, _peer) = test_server_and_player()?;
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
        let client = player.client.java().ok_or("No Java client")?;
        client.close();
        client.await_tasks().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn command_send_event_filters_root_commands_without_adding_unpermitted_ones()
    -> Result<(), Box<dyn std::error::Error>> {
        let (server, player, peer) = test_server_and_player()?;
        let scope = Arc::new(CommandScope::default());
        let current = &server.command_dispatcher;
        let baseline = current.load().tree.len() as i32;
        current
            .register(
                &scope,
                &command("obsolete", "").executes(NoopExecutor).build(),
                &["gone".into()],
                None,
            )
            .unwrap();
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
        current
            .register(
                &owner,
                &command("op_only_cmd", "op")
                    .requires("minecraft:command.op")
                    .executes(NoopExecutor)
                    .build(),
                &[],
                None,
            )
            .unwrap();

        // Removing earlier nodes must also renumber the surviving Java root children.
        assert!(current.close(&scope).is_some());

        let seen = Arc::new(Mutex::new(Vec::new()));
        server.plugin_manager.register_blocking(
            Arc::new(CommandFilterHandler { seen: seen.clone() }),
            EventPriority::Normal,
            None,
        );

        send_commands(&player, &server);

        let mut names = std::mem::take(
            &mut *seen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        names.retain(|name| name.ends_with("_cmd"));
        names.sort_unstable();
        assert_eq!(names, ["allowed_cmd", "hidden_cmd"]);

        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let packet =
            tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet()).await??;
        assert_eq!(packet.id, CCommands::to_id(CURRENT_MC_VERSION));

        let mut cursor = &packet.payload[..];
        let node_count = cursor.get_var_int()?.0;
        assert_eq!(node_count, baseline + 5);
        let root_flags = cursor.get_u8()?;
        assert_eq!(root_flags, 0);
        let root_children_len = cursor.get_var_int()?.0;
        assert_eq!(root_children_len, 1);
        let only_child_idx = cursor.get_var_int()?.0;
        // The alias follows the root, both literals and its hidden primary.
        assert_eq!(only_child_idx, baseline + 3);

        let bedrock = super::bedrock_commands(&player, &server, &server.command_dispatcher.load());
        assert_eq!(bedrock.commands.len(), 1);
        let alias = &bedrock.commands[0];
        assert_eq!(alias.name, "allowed_cmd");
        assert_eq!(alias.overloads.len(), 1);
        let params = &alias.overloads[0].parameter_data;
        assert_eq!(params.len(), 1);
        assert_eq!(params[0].name, "run");

        if let Some(client) = player.client.java() {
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

        client.close();
        client.await_tasks().await;
        Ok(())
    }
}
