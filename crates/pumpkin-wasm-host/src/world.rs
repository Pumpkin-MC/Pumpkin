use crate::plugin::WasmPlugin;
use crate::pumpkin;
use crate::pumpkin::plugin::game_rules::{
    GameRule as WitGameRule, GameRuleValue as WitGameRuleValue,
};
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_plugin_host::world::{BiomeIndex, GeneratorBackend};
use std::path::Path;
use std::sync::Arc;

impl From<WitGameRule> for GameRule {
    fn from(rule: WitGameRule) -> Self {
        // SAFETY: WIT GameRule and the internal GameRule have identical variant order.
        unsafe { std::mem::transmute::<u8, Self>(rule as u8) }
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
        particle.try_into()
    }
}

impl TryFrom<pumpkin::plugin::particles::Particle> for pumpkin_data::particle::Particle {
    type Error = String;

    fn try_from(particle: pumpkin::plugin::particles::Particle) -> Result<Self, Self::Error> {
        Self::from_id(particle as u16)
            .ok_or_else(|| format!("Unknown particle ID: {}", particle as u16))
    }
}

impl From<pumpkin::plugin::sounds::Sound> for Result<pumpkin_data::sound::Sound, String> {
    fn from(sound: pumpkin::plugin::sounds::Sound) -> Self {
        sound.try_into()
    }
}

impl TryFrom<pumpkin::plugin::sounds::Sound> for pumpkin_data::sound::Sound {
    type Error = String;

    fn try_from(sound: pumpkin::plugin::sounds::Sound) -> Result<Self, Self::Error> {
        let index = sound as usize;
        Self::slice()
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

impl GeneratorBackend for WasmPlugin {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn force_load_host_calls_leave_lifecycle_callbacks_for_the_world_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
        use pumpkin_core::{
            data::VanillaData,
            plugin::{BoxFuture, EventPriority, EventRwHandler, world::ChunkLoad},
            server::Server,
        };
        use pumpkin_plugin_host::{world::WorldHandle, world_chunks::ChunkHandle};
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::atomic::{AtomicU8, Ordering};

        #[derive(Default)]
        struct Loaded(AtomicU8);
        impl EventRwHandler<ChunkLoad> for Loaded {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut ChunkLoad,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if event.chunk.z == 0 && (0..2).contains(&event.chunk.x) {
                        self.0.fetch_or(1 << event.chunk.x, Ordering::Relaxed);
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = Server::new(
            BasicConfiguration {
                default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
                allow_nether: false,
                allow_end: false,
                ..Default::default()
            },
            AdvancedConfiguration::default(),
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let loaded = Arc::new(Loaded::default());
        server.plugin_manager.register_blocking::<ChunkLoad, _>(
            loaded.clone(),
            EventPriority::Normal,
            None,
        );
        world
            .level
            .insert_loaded_chunk(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        WorldHandle(world.clone()).set_chunk_force_loaded(0, 0, true);

        let chunk = ChunkData::empty_sync(1, 0);
        world
            .level
            .insert_loaded_chunk(Vector2::new(1, 0), chunk.clone());
        let force = ChunkHandle((world.clone(), Arc::downgrade(&chunk))).set_force_loaded(true);
        let before_tick = loaded.0.load(Ordering::Relaxed);
        world.update_active_chunks();
        let after_tick = loaded.0.load(Ordering::Relaxed);
        server.shutdown().await;

        force?;
        assert_eq!(
            before_tick, 0,
            "A force-load host call dispatched lifecycle callbacks"
        );
        assert_eq!(
            after_tick, 0b11,
            "The world tick missed a queued chunk load"
        );
        Ok(())
    }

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
                pumpkin_data::particle::Particle::try_from(wit).ok(),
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
            assert_eq!(
                pumpkin_data::sound::Sound::try_from(wit).ok(),
                Some(internal)
            );
        }
    }
}
