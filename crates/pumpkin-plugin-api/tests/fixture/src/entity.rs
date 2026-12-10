use pumpkin_plugin_api::{
    Server,
    ai::{AiGoal, register_ai_goal},
    display::EntityDisplayExt,
    host::{scheduler, world::Entity},
};

struct NotDisplay;

impl AiGoal for NotDisplay {
    async fn can_start(&self, _server: Server, entity: Entity) -> bool {
        // A failed cast must leave the original entity handle valid for the next cast.
        entity.as_display().is_none() && entity.as_interaction().is_none()
    }

    async fn start(&self, _server: Server, _entity: Entity) {
        scheduler::cancel_task(101);
    }
    async fn tick(&self, _server: Server, _entity: Entity) {
        scheduler::cancel_task(102);
    }
    async fn stop(&self, _server: Server, _entity: Entity) {
        scheduler::cancel_task(103);
    }
}

pub(crate) fn register() {
    register_ai_goal(NotDisplay);
}
