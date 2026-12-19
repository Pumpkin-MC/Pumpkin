use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use pumpkin_core::{
    entity::{Entity, EntityBase, interaction::InteractionEntity},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        player::player_interact_entity_event::PlayerInteractEntityEvent,
    },
    server::Server,
};
use pumpkin_data::entity::EntityType;
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::server::play::{ActionType, SAttack},
};

use crate::bot::{HeadlessBot, MAX_POLL_TICKS};

#[derive(Default)]
struct Recorder(Mutex<Vec<(i32, ActionType)>>);

impl Recorder {
    fn seen(&self) -> Vec<(i32, ActionType)> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl EventRwHandler<PlayerInteractEntityEvent> for Recorder {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerInteractEntityEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((event.target.get_entity().entity_id, event.action));
        })
    }
}

pub async fn run_attack_event_test(
    server: &Arc<Server>,
    bot: &mut HeadlessBot,
    summary_lines: &mut Vec<String>,
) -> Result<(), String> {
    let player = server
        .get_player_by_name(&bot.name)
        .ok_or("Missing attack event test player")?;
    let world = player.world();
    let at = player.position().add_raw(1.0, 0.0, 0.0);
    let target = InteractionEntity::new(Entity::new(world.clone(), at, &EntityType::INTERACTION));
    if !world.spawn_entity(target.clone()) {
        return Err("attack_event: could not spawn the interaction entity".into());
    }
    let target_id = target.get_entity().entity_id;

    let recorder = Arc::new(Recorder::default());
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEntityEvent, _>(
            recorder.clone(),
            EventPriority::Normal,
            None,
        );

    bot.send_packet(&SAttack {
        entity_id: VarInt(target_id),
    })
    .await?;
    for _ in 0..MAX_POLL_TICKS {
        server.tick().await.map_err(|error| error.to_string())?;
        tokio::time::sleep(Duration::from_millis(5)).await;
        if !recorder.seen().is_empty() {
            break;
        }
    }

    let seen = recorder.seen();
    if seen != [(target_id, ActionType::Attack)] {
        return Err(format!(
            "attack_event: expected one Attack event on entity {target_id}, got {seen:?}"
        ));
    }

    summary_lines.push("[PASS] bot:attack_packet_fires_interact_entity_event".to_string());
    Ok(())
}
