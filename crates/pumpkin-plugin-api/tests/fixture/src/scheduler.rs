use pumpkin_plugin_api::{
    Result, TextComponent,
    scheduler::{schedule_delayed_task, schedule_repeating_task},
};

pub(crate) fn register() {
    let message = std::cell::Cell::new("fixture task ran".to_string());
    schedule_delayed_task(20, move |server| async move {
        server
            .broadcast_message(
                TextComponent::text(&message.into_inner()),
                TextComponent::text("Server"),
            )
            .await;
    });
    schedule_repeating_task(20, 40, |server| async move {
        server
            .broadcast_message(
                TextComponent::text("fixture repeating task ran"),
                TextComponent::text("Server"),
            )
            .await;
    });
}

pub(crate) fn check_cancelled_tasks() -> Result<()> {
    use std::sync::Arc;
    let captured = Arc::new(());
    let delayed = Arc::downgrade(&captured);
    let task = schedule_delayed_task(20, move |_server| async move {
        drop(captured);
    });
    pumpkin_plugin_api::scheduler::cancel_task(task);
    if delayed.upgrade().is_some() {
        return Err("cancelled delayed task retains its closure".into());
    }

    let captured = Arc::new(());
    let repeating = Arc::downgrade(&captured);
    let task = schedule_repeating_task(20, 40, move |_server| {
        let captured = Arc::clone(&captured);
        async move { drop(captured) }
    });
    pumpkin_plugin_api::scheduler::cancel_task(task);
    if repeating.upgrade().is_some() {
        return Err("cancelled repeating task retains its closure".into());
    }
    Ok(())
}

pub(crate) fn unload() {
    pumpkin_plugin_api::host::scheduler::cancel_task(77);
}
