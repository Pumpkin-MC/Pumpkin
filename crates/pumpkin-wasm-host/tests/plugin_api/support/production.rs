use super::{component, environment};
use futures::FutureExt;
use pumpkin_config::TelemetryConfig;
use pumpkin_core::{
    data::VanillaData, entity::player::simulated_player::SimulatedPlayer, plugin::Payload,
    server::Server, world::World,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_wasm_host::WasmPluginLoader;
use pumpkin_world::world::BlockFlags;
use serde_json::{Value, json};
use std::{
    panic::{AssertUnwindSafe, resume_unwind},
    sync::Arc,
};

const PLUGIN: &str = "protection-fixture";
pub(crate) const SETUP_FLAGS: BlockFlags =
    BlockFlags::NOTIFY_LISTENERS.union(BlockFlags::FORCE_STATE);

pub(crate) struct Fixture {
    pub(crate) server: Arc<Server>,
    _directory: tempfile::TempDir,
}

impl Fixture {
    pub(crate) async fn run<T>(test: impl AsyncFnOnce(&Self) -> T) -> T {
        let guest = component::fixture_path("production-host");
        let directory = tempfile::tempdir().unwrap();
        let world = directory.path().join("primary");
        copy_world(&component::directory().join("world"), &world);
        let server = Server::new(
            environment::basic(&world),
            environment::advanced(),
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![Arc::new(WasmPluginLoader::new(false))],
        )
        .await
        .expect("fixture server");
        let fixture = Self {
            server,
            _directory: directory,
        };
        let server = &fixture.server;
        let result = AssertUnwindSafe(async {
            server
                .plugin_manager
                .try_load_plugin(server, &guest)
                .await
                .expect("load guest fixture");
            assert!(
                server.plugin_manager.is_plugin_loaded(PLUGIN),
                "guest on_load failed"
            );
            test(&fixture).await
        })
        .catch_unwind()
        .await;

        // Finish both cleanup steps before propagating the original test panic.
        let unload = AssertUnwindSafe(server.plugin_manager.unload_plugin(PLUGIN))
            .catch_unwind()
            .await;
        let shutdown = AssertUnwindSafe(server.shutdown()).catch_unwind().await;
        match (result, unload, shutdown) {
            (Err(panic), _, _) | (_, Err(panic), _) | (_, _, Err(panic)) => resume_unwind(panic),
            (Ok(value), Ok(unloaded), Ok(())) => {
                unloaded.expect("unload fixture");
                value
            }
        }
    }

    pub(crate) fn world(&self) -> Arc<World> {
        self.server.worlds.load()[0].clone()
    }

    pub(crate) fn worlds(&self) -> [Arc<World>; 2] {
        [
            self.world(),
            self.server
                .create_world("other".into(), Dimension::OVERWORLD),
        ]
    }

    pub(crate) async fn request(&self, request: Value) -> Value {
        let reply = self
            .server
            .plugin_manager
            .send_message(
                "test-harness",
                PLUGIN,
                &serde_json::to_vec(&request).unwrap(),
            )
            .await
            .expect("fixture is loaded")
            .expect("fixture request failed");
        serde_json::from_slice(&reply).expect("fixture returned JSON")
    }

    pub(crate) async fn mode(&self, mode: &str) {
        self.request(json!({"mode": mode})).await;
    }

    pub(crate) async fn mode_for(&self, mode: &str, kind: &str) {
        self.request(json!({"mode": mode, "only": kind})).await;
    }

    pub(crate) async fn observations(&self) -> Vec<Value> {
        serde_json::from_value(self.request(json!({"op": "observations"})).await).unwrap()
    }

    pub(crate) fn fire<E: Payload + 'static>(&self, event: E) -> E {
        self.server
            .plugin_manager
            .fire_blocking(&self.server, event)
    }

    pub(crate) async fn player(&self, world: &Arc<World>) -> Arc<SimulatedPlayer> {
        self.server
            .spawn_simulated_player(
                world,
                "FixturePlayer",
                Vector3::new(8.5, 300.0, 8.5),
                GameMode::Survival,
            )
            .await
            .expect("simulated player")
    }
}

pub(crate) const fn coordinates(pos: BlockPos) -> [i32; 3] {
    [pos.0.x, pos.0.y, pos.0.z]
}

pub(crate) async fn prepare(world: &World, pos: BlockPos) {
    // Fetching drops its temporary load ticket, so keep the chunk loaded until shutdown.
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(pos.chunk_position());
        loading.send_change();
    };
    world
        .level
        .get_or_fetch_chunk(pos.chunk_position(), |_| ())
        .await;
}

fn copy_world(source: &std::path::Path, destination: &std::path::Path) {
    std::fs::create_dir_all(destination).expect("fixture world directory");
    for entry in std::fs::read_dir(source).expect("prepared world") {
        let entry = entry.expect("prepared world entry");
        let target = destination.join(entry.file_name());
        if entry
            .file_type()
            .expect("prepared world file type")
            .is_dir()
        {
            copy_world(&entry.path(), &target);
        } else {
            // World files need separate copies because tests can save and reload them.
            std::fs::copy(entry.path(), target).expect("copy prepared world");
        }
    }
}
