use pumpkin_plugin_api::{
    Context, Result, Server,
    command::{
        Command, CommandError, CommandNode, CommandSender, CommandSuggestion, CommandSuggestions,
        ConsumedArgs, SuggestionRequest,
    },
    commands::{CommandHandler, CommandSuggestionHandler},
};

struct Ping;

impl CommandHandler for Ping {
    async fn handle(
        &self,
        sender: CommandSender,
        _server: Server,
        _args: ConsumedArgs,
    ) -> Result<i32, CommandError> {
        Ok(i32::from(
            sender.has_permission("fixture.ping".to_string()).await,
        ))
    }
}

struct Suggest;

impl CommandSuggestionHandler for Suggest {
    async fn suggest(
        &self,
        _sender: CommandSender,
        _server: Server,
        request: SuggestionRequest,
    ) -> CommandSuggestions {
        CommandSuggestions {
            start: request.start,
            length: request.remaining.len() as u32,
            values: vec![CommandSuggestion {
                value: "fixture".into(),
                tooltip: None,
            }],
        }
    }
}

pub(crate) async fn register(context: &Context) -> Result<()> {
    let ping = Command::new(&["ping".to_string()], "replies when allowed").execute(Ping);
    let node = CommandNode::literal("complete").suggest(Suggest);
    context
        .register_command(ping.then(node), "fixture.ping".to_string())
        .await;
    Ok(())
}
