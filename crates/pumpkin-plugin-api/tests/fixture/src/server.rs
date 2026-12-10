use pumpkin_plugin_api::{Dimension, Result, Server};
use serde_json::{Value, json};

pub(crate) async fn seed_reload(server: Server, seed: i64) -> Result<Value> {
    let created = server
        .create_world_with_seed("fixture_reload".into(), Dimension::Overworld, Some(seed))
        .await;
    let before = created.get_seed();
    created.save().await?;
    drop(created);
    server.unload_world("fixture_reload".into()).await?;
    let unloaded = server.get_world_by_name("fixture_reload").is_none();
    let reloaded = server
        .create_world("fixture_reload".into(), Dimension::Overworld)
        .await;
    Ok(json!({"before": before, "after": reloaded.get_seed(), "unloaded": unloaded}))
}

pub(crate) async fn worlds(server: Server) -> Value {
    let seeded = server
        .create_world_with_seed("fixture_seeded".into(), Dimension::Overworld, Some(42))
        .await;
    let existing = server
        .create_world_with_seed("fixture_seeded".into(), Dimension::Overworld, Some(99))
        .await;
    let inherited = server
        .create_world("fixture_default".into(), Dimension::Overworld)
        .await;
    json!({"seeded": seeded.get_seed(), "existing": existing.get_seed(),
        "default": inherited.get_seed(), "name": seeded.get_name()})
}
