use pumpkin_plugin_api::{
    Context, IpcMessage, Plugin, PluginId, PluginMetadata, Result, register_plugin,
};
use std::sync::{Arc, Mutex};

struct Fixture {
    context: Mutex<Option<Arc<Context>>>,
}

impl Plugin for Fixture {
    fn new() -> Self {
        Self {
            context: Mutex::new(None),
        }
    }

    fn metadata(&self) -> PluginMetadata {
        let name = if cfg!(feature = "controlled-host") {
            "fixture"
        } else {
            "protection-fixture"
        };
        PluginMetadata {
            name: name.into(),
            version: "0.0.0".into(),
            authors: Vec::new(),
            description: "Plugin API component fixture".into(),
            dependencies: Vec::new(),
            permissions: Vec::new(),
        }
    }

    async fn on_load(&self, context: Context) -> Result<()> {
        #[cfg(feature = "production-host")]
        crate::event::register(&context);
        *self.context.lock().unwrap() = Some(Arc::new(context));
        Ok(())
    }

    async fn on_unload(&self, _context: Context) -> Result<()> {
        #[cfg(feature = "controlled-host")]
        crate::scheduler::unload();
        Ok(())
    }

    async fn handle_ipc_message(
        &self,
        sender: PluginId,
        message: IpcMessage,
    ) -> Result<IpcMessage> {
        let context = self.context.lock().unwrap().clone();
        #[cfg(feature = "controlled-host")]
        {
            crate::support::controlled::dispatch(context, sender, message).await
        }
        #[cfg(feature = "production-host")]
        {
            let _ = sender;
            crate::support::protocol::dispatch(
                context.as_deref().ok_or("fixture is not loaded")?,
                &message,
            )
            .await
        }
    }
}

register_plugin!(Fixture);
