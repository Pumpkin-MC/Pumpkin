use crate::support::protocol::position;
use pumpkin_plugin_api::Context;
use pumpkin_plugin_api::events::{
    EntityDamageByBlockEvent, EntityDamageByEntityEvent, EntityDamageEvent,
};
use serde_json::json;

world_event!(
    EntityDamageEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "damage": data.damage}),
    {
        if mode == "edit" {
            data.damage = 2.5;
        }
    }
);

world_event!(
    EntityDamageByBlockEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "damager": data.damager_pos.as_ref().map(position), "damage": data.damage}),
    {
        if mode == "edit" {
            data.damage = 2.5;
        }
    }
);

world_event!(
    EntityDamageByEntityEvent,
    data,
    mode,
    json!({"entity": data.entity_id, "damager": data.damager_id,
        "shooter": data.shooter_uuid.map(|id| id.to_string()), "damage": data.damage}),
    {
        if mode == "edit" {
            data.damage = 2.5;
        }
    }
);
pub mod explosion;

pub(crate) fn register(context: &Context) {
    explosion::register(context);
    register_events!(context; EntityDamageEvent, EntityDamageByBlockEvent, EntityDamageByEntityEvent);
}
