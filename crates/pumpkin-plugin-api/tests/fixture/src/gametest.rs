use pumpkin_plugin_api::{
    gametest::{register_async_test, register_entity_predicate, register_void_callback},
    host::world::Entity,
};

pub(crate) fn register() {
    register_entity_predicate(Entity::is_on_ground);
    let done = register_void_callback(|| {});
    register_async_test(move |test| async move {
        let _ = test.succeed_when(done);
    });
}
