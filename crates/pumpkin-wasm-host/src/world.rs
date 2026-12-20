use crate::LockIgnorePoison;
use crate::plugin::WasmPlugin;
use crate::pumpkin;
use crate::pumpkin::plugin::game_rules::{
    GameRule as WitGameRule, GameRuleValue as WitGameRuleValue,
};
use crate::pumpkin::plugin::world::BlockDirection as WitBlockDirection;
use crate::state::ChunkBuffer;
use pumpkin_data::BlockDirection as InternalBlockDirection;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_plugin_host::world::{BiomeIndex, GeneratorBackend, World};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

pub(crate) fn from_wit_game_rule(rule: WitGameRule) -> GameRule {
    // SAFETY: WIT GameRule and pumpkin_data::game_rules::GameRule have identical variant order
    unsafe { std::mem::transmute::<u8, GameRule>(rule as u8) }
}

impl From<WitGameRule> for GameRule {
    fn from(rule: WitGameRule) -> Self {
        from_wit_game_rule(rule)
    }
}

impl From<GameRuleValue<i64, bool>> for WitGameRuleValue {
    fn from(value: GameRuleValue<i64, bool>) -> Self {
        match value {
            GameRuleValue::Int(v) => Self::Int(v.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
            GameRuleValue::Bool(v) => Self::Bool(v),
        }
    }
}

impl From<WitGameRuleValue> for GameRuleValue<i64, bool> {
    fn from(value: WitGameRuleValue) -> Self {
        match value {
            WitGameRuleValue::Int(v) => Self::Int(i64::from(v)),
            WitGameRuleValue::Bool(v) => Self::Bool(v),
        }
    }
}

impl From<pumpkin::plugin::particles::Particle>
    for Result<pumpkin_data::particle::Particle, String>
{
    fn from(particle: pumpkin::plugin::particles::Particle) -> Self {
        pumpkin_data::particle::Particle::from_id(particle as u16)
            .ok_or_else(|| format!("Unknown particle ID: {}", particle as u16))
    }
}

impl From<pumpkin::plugin::sounds::Sound> for Result<pumpkin_data::sound::Sound, String> {
    fn from(sound: pumpkin::plugin::sounds::Sound) -> Self {
        let index = sound as usize;
        pumpkin_data::sound::Sound::slice()
            .get(index)
            .copied()
            .ok_or_else(|| format!("Invalid sound index: {index}"))
    }
}

impl From<pumpkin::plugin::biomes::Biome> for BiomeIndex {
    fn from(biome: pumpkin::plugin::biomes::Biome) -> Self {
        Self::from_wit_index(biome as u8)
    }
}

impl From<BiomeIndex> for pumpkin::plugin::biomes::Biome {
    fn from(biome: BiomeIndex) -> Self {
        // SAFETY: `BiomeIndex` is constructed from a valid `Biome::ALL` index or `WitBiome`.
        unsafe { std::mem::transmute::<u8, Self>(biome.raw_index()) }
    }
}

pub(crate) const fn to_wasm_block_direction(dir: InternalBlockDirection) -> WitBlockDirection {
    match dir {
        InternalBlockDirection::Down => WitBlockDirection::Down,
        InternalBlockDirection::Up => WitBlockDirection::Up,
        InternalBlockDirection::North => WitBlockDirection::North,
        InternalBlockDirection::South => WitBlockDirection::South,
        InternalBlockDirection::West => WitBlockDirection::West,
        InternalBlockDirection::East => WitBlockDirection::East,
    }
}

struct ProtoChunkRestore<'a> {
    target: &'a mut pumpkin_world::ProtoChunk,
    source: Arc<StdMutex<pumpkin_world::ProtoChunk>>,
}

impl Drop for ProtoChunkRestore<'_> {
    fn drop(&mut self) {
        let mut source = self.source.lock_ignore_poison();
        std::mem::swap(self.target, &mut source);
    }
}

#[derive(Clone)]
pub struct WasmChunkGenerator {
    pub generator_id: u32,
    pub plugin: Arc<WasmPlugin>,
    pub dimension: pumpkin_data::dimension::Dimension,
    pub seed: u64,
    pub server: Arc<pumpkin_core::server::Server>,
}

impl WasmChunkGenerator {
    fn invoke_phase(
        &self,
        phase: pumpkin::plugin::world::GenerationPhase,
        proto_chunk: &mut pumpkin_world::ProtoChunk,
    ) {
        let x = proto_chunk.x;
        let z = proto_chunk.z;
        let min_y = proto_chunk.bottom_y() as i32;
        let height = proto_chunk.height() as u32;
        let placeholder_generator =
            pumpkin_world::generation::generator::WorldGenerator::Custom(Arc::new(self.clone()));
        let placeholder = pumpkin_world::ProtoChunk::new(x, z, &placeholder_generator);
        let owned_proto_chunk = std::mem::replace(proto_chunk, placeholder);
        let shared_proto_chunk = Arc::new(StdMutex::new(owned_proto_chunk));
        let _restore = ProtoChunkRestore {
            target: proto_chunk,
            source: Arc::clone(&shared_proto_chunk),
        };
        let chunk_buffer = ChunkBuffer {
            x,
            z,
            min_y,
            height,
            proto_chunk: Arc::clone(&shared_proto_chunk),
        };

        let plugin = Arc::clone(&self.plugin);
        let generator_id = self.generator_id;
        let run = async {
            let result = self
                .plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let (buffer_resource, buffer_rep) = guest.with(|mut store| {
                            let resource = store.data_mut().add(chunk_buffer)?;
                            let rep = resource.rep();
                            Ok::<_, wasmtime::Error>((resource, rep))
                        })?;
                        let result = plugin
                            .instance::<crate::Plugin>()
                            .call_handle_generate_phase(
                                &mut guest,
                                generator_id,
                                phase,
                                buffer_resource,
                            )
                            .await;
                        guest.with(|mut store| {
                            let _ = store.data_mut().resource_table.delete::<ChunkBuffer>(
                                wasmtime::component::Resource::new_own(buffer_rep),
                            );
                        });
                        result
                    })
                })
                .await;
            if let Err(error) = result {
                panic!("Wasm chunk generation phase failed for generator {generator_id}: {error}");
            }
        };

        // Tokio runtime probably won't be available since chunk gen happens on rayon
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| {
                self.server.runtime.block_on(run);
            });
        } else {
            self.server.runtime.block_on(run);
        }
    }
}

impl pumpkin_world::generation::generator::CustomChunkGenerator for WasmChunkGenerator {
    fn dimension(&self) -> &pumpkin_data::dimension::Dimension {
        &self.dimension
    }

    fn seed(&self) -> u64 {
        self.seed
    }

    fn step_to_biomes(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Biomes, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Biomes;
    }

    fn step_to_noise(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Noise, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Noise;
    }

    fn step_to_surface(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Surface, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Surface;
    }

    fn step_to_carvers(&self, chunk: &mut pumpkin_world::ProtoChunk) {
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Carvers;
    }

    fn step_to_features(
        &self,
        cache: &mut pumpkin_world::chunk_system::generation_cache::Cache,
        _block_registry: &dyn pumpkin_world::world::WorldPortalExt,
    ) {
        let mid = ((cache.size * cache.size) >> 1) as usize;
        let chunk = cache.chunks[mid].get_proto_chunk_mut();
        self.invoke_phase(pumpkin::plugin::world::GenerationPhase::Features, chunk);
        chunk.stage = pumpkin_world::chunk_system::StagedChunkEnum::Features;
    }
}

impl GeneratorBackend for WasmPlugin {
    fn callback(
        self: Arc<Self>,
        world: &World,
        server: Arc<pumpkin_core::server::Server>,
        generator_id: u32,
    ) -> Arc<dyn pumpkin_world::generation::generator::CustomChunkGenerator> {
        Arc::new(WasmChunkGenerator {
            generator_id,
            plugin: self,
            dimension: world.dimension.clone(),
            seed: world.level.seed.0,
            server,
        })
    }

    fn compile(
        &self,
        bytes: &[u8],
        dimension: pumpkin_data::dimension::Dimension,
        seed: u64,
        config: Vec<u8>,
        cache_dir: Option<&Path>,
    ) -> Result<Arc<dyn pumpkin_world::generation::generator::CustomChunkGenerator>, String> {
        let worker = crate::worldgen_worker::SyncWasmWorldgen::new(
            bytes, dimension, seed, config, cache_dir,
        )
        .map_err(|err| err.to_string())?;
        Ok(Arc::new(worker))
    }
}

pub(crate) fn from_wit_sound(
    sound: pumpkin::plugin::sounds::Sound,
) -> wasmtime::Result<pumpkin_data::sound::Sound> {
    // The WIT enum is generated from the same sound list as `Sound`, in the same order.
    let index = sound as usize;
    pumpkin_data::sound::Sound::slice()
        .get(index)
        .copied()
        .ok_or_else(|| wasmtime::Error::msg(format!("Invalid sound index: {index}")))
}

#[must_use]
pub const fn from_wit_sound_category(
    category: pumpkin::plugin::sounds::SoundCategory,
) -> pumpkin_data::sound::SoundCategory {
    match category {
        pumpkin::plugin::sounds::SoundCategory::Master => {
            pumpkin_data::sound::SoundCategory::Master
        }
        pumpkin::plugin::sounds::SoundCategory::Music => pumpkin_data::sound::SoundCategory::Music,
        pumpkin::plugin::sounds::SoundCategory::Records => {
            pumpkin_data::sound::SoundCategory::Records
        }
        pumpkin::plugin::sounds::SoundCategory::Weather => {
            pumpkin_data::sound::SoundCategory::Weather
        }
        pumpkin::plugin::sounds::SoundCategory::Blocks => {
            pumpkin_data::sound::SoundCategory::Blocks
        }
        pumpkin::plugin::sounds::SoundCategory::Hostile => {
            pumpkin_data::sound::SoundCategory::Hostile
        }
        pumpkin::plugin::sounds::SoundCategory::Neutral => {
            pumpkin_data::sound::SoundCategory::Neutral
        }
        pumpkin::plugin::sounds::SoundCategory::Players => {
            pumpkin_data::sound::SoundCategory::Players
        }
        pumpkin::plugin::sounds::SoundCategory::Ambient => {
            pumpkin_data::sound::SoundCategory::Ambient
        }
        pumpkin::plugin::sounds::SoundCategory::Voice => pumpkin_data::sound::SoundCategory::Voice,
        pumpkin::plugin::sounds::SoundCategory::Ui => pumpkin_data::sound::SoundCategory::Ui,
    }
}

fn convert_generator_phases(
    phases: pumpkin::plugin::world::GeneratorPhases,
) -> pumpkin_world::generation::generator::GeneratorPhases {
    use pumpkin::plugin::world::PhaseMode as WitPhaseMode;
    use pumpkin_world::generation::generator::{GeneratorPhases, PhaseMode};

    let convert_mode = |mode: WitPhaseMode| match mode {
        WitPhaseMode::Vanilla => PhaseMode::Vanilla,
        WitPhaseMode::Custom => PhaseMode::Custom,
        WitPhaseMode::Skip => PhaseMode::Skip,
    };
    GeneratorPhases {
        biomes: convert_mode(phases.biomes),
        noise: convert_mode(phases.noise),
        surface: convert_mode(phases.surface),
        carvers: convert_mode(phases.carvers),
        features: convert_mode(phases.features),
        vanilla_structures: phases.vanilla_structures,
    }
}

/// The vanilla generator a base worker needs, if any, and the worker.
type WorkerBase = (
    Option<Arc<pumpkin_world::generation::generator::VanillaGenerator>>,
    Arc<dyn pumpkin_world::generation::generator::CustomChunkGenerator>,
);

/// Compiles a base worldgen worker and picks the vanilla generator its phases need, reusing
/// `existing_vanilla` so the world keeps its noise settings and structure cache.
fn build_worker_base(
    wasm_bytes: &[u8],
    dimension: pumpkin_data::dimension::Dimension,
    seed: u64,
    config: Vec<u8>,
    cache_dir: Option<&Path>,
    phases: pumpkin_world::generation::generator::GeneratorPhases,
    existing_vanilla: Option<Arc<pumpkin_world::generation::generator::VanillaGenerator>>,
) -> Result<WorkerBase, String> {
    let worker = crate::worldgen_worker::SyncWasmWorldgen::new(
        wasm_bytes,
        dimension.clone(),
        seed,
        config,
        cache_dir,
    )
    .map_err(|err| err.to_string())?;
    // An existing world keeps its vanilla generator even when no phase uses it now, so a later
    // worker that does use it gets the world's own noise settings back.
    let vanilla = existing_vanilla.or_else(|| {
        phases.uses_vanilla().then(|| {
            Arc::new(
                pumpkin_world::generation::generator::VanillaGenerator::new_with_settings(
                    pumpkin_util::world_seed::Seed(seed),
                    dimension,
                    None,
                ),
            )
        })
    });
    Ok((vanilla, Arc::new(worker)))
}

/// Compiles a worldgen worker and wraps it in a hybrid generator for a new world.
pub(crate) fn build_hybrid_generator(
    wasm_bytes: &[u8],
    config: Vec<u8>,
    cache_dir: Option<&Path>,
    phases: pumpkin::plugin::world::GeneratorPhases,
    existing: &pumpkin_world::generation::generator::WorldGenerator,
) -> Result<Arc<pumpkin_world::generation::generator::WorldGenerator>, String> {
    use pumpkin_world::generation::generator::{HybridChunkGenerator, WorldGenerator};

    let phases = convert_generator_phases(phases);
    let (vanilla, worker) = build_worker_base(
        wasm_bytes,
        existing.dimension().clone(),
        existing.seed(),
        config,
        cache_dir,
        phases,
        existing.vanilla().cloned(),
    )?;
    Ok(Arc::new(WorldGenerator::Hybrid(Box::new(
        HybridChunkGenerator::new(vanilla, Some(worker), phases),
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wit_particle_ids_match_internal_particle_ids() {
        let cases = [
            (
                pumpkin::plugin::particles::Particle::AngryVillager,
                pumpkin_data::particle::Particle::AngryVillager,
            ),
            (
                pumpkin::plugin::particles::Particle::HappyVillager,
                pumpkin_data::particle::Particle::HappyVillager,
            ),
            (
                pumpkin::plugin::particles::Particle::SulfurCubeGoo,
                pumpkin_data::particle::Particle::SulfurCubeGoo,
            ),
        ];

        for (wit, internal) in cases {
            assert_eq!(
                pumpkin_data::particle::Particle::from_id(wit as u16),
                Some(internal)
            );
        }
    }

    #[test]
    fn wit_sounds_match_internal_sounds() {
        let cases = [
            (
                pumpkin::plugin::sounds::Sound::EntityAllayAmbientWithItem,
                pumpkin_data::sound::Sound::EntityAllayAmbientWithItem,
            ),
            (
                pumpkin::plugin::sounds::Sound::EntityExperienceOrbPickup,
                pumpkin_data::sound::Sound::EntityExperienceOrbPickup,
            ),
            (
                pumpkin::plugin::sounds::Sound::MusicDisc11,
                pumpkin_data::sound::Sound::MusicDisc11,
            ),
            (
                pumpkin::plugin::sounds::Sound::BlockRedShrubPlace,
                pumpkin_data::sound::Sound::BlockRedShrubPlace,
            ),
        ];

        for (wit, internal) in cases {
            assert_eq!(from_wit_sound(wit).ok(), Some(internal));
        }
    }
}
