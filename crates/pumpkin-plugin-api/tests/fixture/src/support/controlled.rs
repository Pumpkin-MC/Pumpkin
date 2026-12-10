use pumpkin_plugin_api::{
    Context, IpcMessage, PluginId, Result,
    host::{ipc, scheduler},
};
use std::sync::Arc;

pub(crate) async fn dispatch(
    context: Option<Arc<Context>>,
    sender: PluginId,
    message: IpcMessage,
) -> Result<IpcMessage> {
    match sender.as_str() {
        "command" => {
            crate::command::register(context.as_deref().ok_or("fixture is not loaded")?).await?;
        }
        "player" => {
            crate::player::exercise(context.as_deref().ok_or("fixture is not loaded")?).await?;
        }
        "recipe" => {
            crate::recipe::exercise(context.as_deref().ok_or("fixture is not loaded")?).await?;
        }
        "enchantments" => {
            crate::enchantments::exercise(context.as_deref().ok_or("fixture is not loaded")?)
                .await?;
        }
        "event" => crate::event::register(context.as_deref().ok_or("fixture is not loaded")?),
        "scheduler" => crate::scheduler::register(),
        "scheduler-cancel" => crate::scheduler::check_cancelled_tasks()?,
        "entity" => crate::entity::register(),
        "world" => crate::world::register(),
        "gametest" => crate::gametest::register(),
        "item-stack" => crate::item_stack::exercise().await,
        "forms" => crate::forms::exercise(),
        "display" => crate::display::exercise(),
        "logging" => crate::logging::exercise(),
        _ => {
            // Task cancellation is synchronous; IPC sends must be awaited.
            scheduler::cancel_task(0);
            return ipc::send_ipc_message(sender, message)
                .await
                .map_err(|()| "ipc send failed".to_string())?;
        }
    }
    Ok(format!("{sender} passed").into_bytes())
}
