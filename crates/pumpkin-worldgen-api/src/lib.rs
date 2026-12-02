//! Rust SDK for synchronous Pumpkin v0.2 worldgen workers (`world worldgen-worker`).
//!
//! Implement [`WorldgenGenerator`] and register it with [`register_worldgen_worker!`].
//! Initialization automatically installs a `tracing` subscriber that forwards log events
//! (`tracing::info!`, `tracing::debug!`, etc.) to the host server over WIT.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};

use tracing_serde_structured::AsSerde;

#[doc(hidden)]
#[allow(clippy::all, clippy::pedantic, clippy::nursery)]
pub mod wit {
    wit_bindgen::generate!({
        path: "../pumpkin-plugin-wit/v0.2",
        world: "worldgen-worker",
        pub_export_macro: true,
        default_bindings_module: "pumpkin_worldgen_api::wit",
    });
}

pub use tracing;
pub use wit::pumpkin::plugin::biomes::Biome;
pub use wit::pumpkin::plugin::logging::{Level as LogLevel, log};
pub use wit::pumpkin::plugin::worldgen_chunk::{
    self, BlockMirror, BlockRotation, HeightmapKind, WorldgenChunkBuffer, WorldgenPhase,
    get_default_block_state, is_block_in_tag, mirror_block_state, resolve_block_state,
    rotate_block_state,
};

struct WitSubscriber {
    next_id: AtomicU64,
}

impl WitSubscriber {
    const fn new() -> Self {
        Self {
            next_id: AtomicU64::new(1),
        }
    }
}

impl tracing::Subscriber for WitSubscriber {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _attrs: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        tracing::span::Id::from_u64(id)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if let Ok(serialized) = postcard::to_allocvec(&event.as_serde()) {
            wit::pumpkin::plugin::logging::log_tracing(&serialized);
        }
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

/// Trait implemented by synchronous Wasm worldgen workers.
///
/// Each generation stage has its own defaulted method so workers only override the stages they
/// need. Call `chunk.run_vanilla()` inside any stage to execute vanilla generation for that phase.
#[allow(unused_variables)]
pub trait WorldgenGenerator: 'static {
    /// Constructs a new per-thread worker instance for the given world `seed` and `config` bytes.
    fn new(seed: u64, config: &[u8]) -> Self
    where
        Self: Sized;

    /// Assigns biomes across the chunk column.
    fn generate_biomes(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Generates the basic terrain shape.
    fn generate_noise(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Applies surface rules such as top layers of grass, sand, and stone.
    fn generate_surface(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Carves caves and canyons.
    fn generate_carvers(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Places features and decorations (3x3 neighbor chunk access is available here).
    fn generate_features(&mut self, chunk: &WorldgenChunkBuffer) {}

    /// Optional spawn position override `(x, y, z)`. Return `None` to fall back to vanilla/origin.
    fn find_spawn_position(&mut self) -> Option<(i32, i32, i32)> {
        None
    }

    /// Top solid block this worker generates at `(x, z)`, so vanilla structures land on its
    /// terrain. Return `None` to keep vanilla's estimate.
    fn structure_surface(&mut self, x: i32, z: i32) -> Option<i32> {
        None
    }

    /// Biome this worker gives the block at `(x, y, z)`, for vanilla structure biome checks.
    /// Return `None` to keep the vanilla biome source.
    fn structure_biome(&mut self, x: i32, y: i32, z: i32) -> Option<Biome> {
        None
    }
}

#[doc(hidden)]
pub mod runtime {
    use super::{RefCell, WitSubscriber, WorldgenChunkBuffer, WorldgenGenerator, WorldgenPhase};

    thread_local! {
        static WORKER: RefCell<Option<Box<dyn WorldgenGenerator>>> = const { RefCell::new(None) };
    }

    pub fn init<G: WorldgenGenerator>(seed: u64, config: &[u8]) {
        let _ = tracing::subscriber::set_global_default(WitSubscriber::new());
        let instance: Box<dyn WorldgenGenerator> = Box::new(G::new(seed, config));
        WORKER.with(|cell| {
            *cell.borrow_mut() = Some(instance);
        });
    }

    pub fn generate_phase(phase: WorldgenPhase, chunk: &WorldgenChunkBuffer) {
        WORKER.with(|cell| {
            if let Some(worker) = cell.borrow_mut().as_mut() {
                match phase {
                    WorldgenPhase::Biomes => worker.generate_biomes(chunk),
                    WorldgenPhase::Noise => worker.generate_noise(chunk),
                    WorldgenPhase::Surface => worker.generate_surface(chunk),
                    WorldgenPhase::Carvers => worker.generate_carvers(chunk),
                    WorldgenPhase::Features => worker.generate_features(chunk),
                }
            }
        });
    }

    #[must_use]
    pub fn find_spawn_position() -> Option<(i32, i32, i32)> {
        WORKER.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .and_then(|worker| worker.find_spawn_position())
        })
    }

    #[must_use]
    pub fn structure_surface(x: i32, z: i32) -> Option<i32> {
        WORKER.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .and_then(|worker| worker.structure_surface(x, z))
        })
    }

    #[must_use]
    pub fn structure_biome(x: i32, y: i32, z: i32) -> Option<super::Biome> {
        WORKER.with(|cell| {
            cell.borrow_mut()
                .as_mut()
                .and_then(|worker| worker.structure_biome(x, y, z))
        })
    }
}

/// Registers a type as the worldgen worker and exports the `worldgen-worker` world from the final
/// component.
///
/// Call it once at the top level of the worker crate with a type that implements
/// [`WorldgenGenerator`]:
///
/// ```rust,ignore
/// register_worldgen_worker!(MyGenerator);
/// ```
#[macro_export]
macro_rules! register_worldgen_worker {
    ($worker_type:ty) => {
        const _: () = {
            struct PumpkinWorldgenComponent;

            impl $crate::wit::Guest for PumpkinWorldgenComponent {
                fn init(seed: u64, config: ::std::vec::Vec<u8>) {
                    $crate::runtime::init::<$worker_type>(seed, &config);
                }

                fn generate_phase(
                    phase: $crate::WorldgenPhase,
                    chunk: &$crate::WorldgenChunkBuffer,
                ) {
                    $crate::runtime::generate_phase(phase, chunk);
                }

                fn find_spawn_position() -> ::core::option::Option<(i32, i32, i32)> {
                    $crate::runtime::find_spawn_position()
                }

                fn structure_surface(x: i32, z: i32) -> ::core::option::Option<i32> {
                    $crate::runtime::structure_surface(x, z)
                }

                fn structure_biome(
                    x: i32,
                    y: i32,
                    z: i32,
                ) -> ::core::option::Option<$crate::Biome> {
                    $crate::runtime::structure_biome(x, y, z)
                }
            }

    $crate::wit::export!(PumpkinWorldgenComponent with_types_in $crate::wit);
        };
    };
}
