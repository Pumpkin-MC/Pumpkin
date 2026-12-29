use crate::LockIgnorePoison;
use crate::plugin::WasmPlugin;
use crate::pumpkin;
use crate::pumpkin::plugin::game_rules::{
    GameRule as WitGameRule, GameRuleValue as WitGameRuleValue,
};
use crate::state::ChunkBuffer;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_plugin_host::world::{BiomeIndex, GeneratorBackend, World};
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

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
    fn requires_guest_callback(&self, stage: pumpkin_world::chunk_system::StagedChunkEnum) -> bool {
        use pumpkin_world::chunk_system::StagedChunkEnum;
        matches!(
            stage,
            StagedChunkEnum::Biomes
                | StagedChunkEnum::Noise
                | StagedChunkEnum::Surface
                | StagedChunkEnum::Features
        )
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    use pumpkin_core::world::World as InternalWorld;
    use pumpkin_data::Block;
    use pumpkin_nbt::{Nbt, NbtCompound};
    use pumpkin_world::chunk::ChunkData;
    use std::path::{Path, PathBuf};

    fn restore_test_world() -> std::io::Result<(Arc<InternalWorld>, Arc<ChunkData>, PathBuf)> {
        use pumpkin_core::block::registry::default_registry;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::world_seed::Seed;
        use pumpkin_world::{level::Level, world_info::LevelData};

        let folder =
            std::env::temp_dir().join(format!("pumpkin-wit-restore-{}", uuid::Uuid::new_v4()));
        let dimension = Dimension::OVERWORLD.clone();
        #[expect(
            clippy::default_trait_access,
            reason = "LevelConfig belongs to pumpkin-config, a transitive dependency of this test"
        )]
        let world = Arc::new(InternalWorld::load(
            Level::from_root_folder(&Default::default(), folder.clone(), 0, dimension.clone())?,
            Arc::new(Arc::new(LevelData::default(Seed(0))).into()),
            dimension,
            default_registry(),
            std::sync::Weak::new(),
        ));
        let chunk = ChunkData::empty_sync(0, 0);
        world.level.loaded_chunks.insert(
            pumpkin_util::math::vector2::Vector2::new(0, 0),
            chunk.clone(),
        );
        Ok((world, chunk, folder))
    }

    fn test_record(id: &str, position: BlockPos) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", id.to_string());
        nbt.put_int("x", position.0.x);
        nbt.put_int("y", position.0.y);
        nbt.put_int("z", position.0.z);
        nbt
    }

    fn restore_through_wit(
        host: &mut PluginHostState,
        world: &Resource<World>,
        position: BlockPos,
        nbt: NbtCompound,
    ) -> wasmtime::Result<Result<(), String>> {
        pumpkin::plugin::world::HostWorld::set_block_entity_nbt(
            host,
            Resource::new_borrow(world.rep()),
            WitBlockPos {
                x: position.0.x,
                y: position.0.y,
                z: position.0.z,
            },
            Nbt::from(nbt).write_unnamed().to_vec(),
        )
    }

    fn pending_record(chunk: &ChunkData, position: &BlockPos) -> Option<NbtCompound> {
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(position)
            .cloned()
    }

    async fn remove_restore_test_world(
        host: PluginHostState,
        world: Arc<InternalWorld>,
        folder: &Path,
    ) -> std::io::Result<()> {
        world.level.shutdown().await;
        drop(host);
        drop(world);
        std::fs::remove_dir_all(folder)
    }

    #[tokio::test]
    async fn wit_restore_rejects_incompatible_nbt_without_activating_saved_entities()
    -> wasmtime::Result<()> {
        use pumpkin::plugin::world::{HostChunk, HostWorld};

        let (world, chunk, folder) = restore_test_world()?;
        let stone = BlockPos::new(8, 64, 8);
        let barrel = BlockPos::new(9, 64, 8);
        chunk.set_block_absolute_y(8, 64, 8, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(9, 64, 8, Block::BARREL.default_state.id);
        let mut saved_barrel = test_record("minecraft:barrel", barrel);
        let mut custom_data = NbtCompound::new();
        custom_data.put_int("marker", 17);
        saved_barrel.put_compound("BukkitValues", custom_data);
        world.add_block_entity_nbt(barrel, &saved_barrel);
        let barrel_was_pending = world.get_live_block_entity(&barrel).is_none();

        let mut host = PluginHostState::new();
        let world_resource = host.add::<World>(world.clone())?;
        let outcomes = [(stone, None), (barrel, Some(saved_barrel))].map(|(position, expected)| {
            let mut nbt = test_record("minecraft:chest", position);
            let mut plugin_data = NbtCompound::new();
            plugin_data.put_int("marker", 99);
            nbt.put_compound("BukkitValues", plugin_data);
            let result = restore_through_wit(&mut host, &world_resource, position, nbt);
            (
                result,
                pending_record(&chunk, &position),
                expected,
                world.custom_block_entity_data.contains_key(&position),
                world.get_live_block_entity(&position).is_some(),
            )
        });
        let borrow_world = || Resource::new_borrow(world_resource.rep());
        let pos = WitBlockPos { x: 9, y: 64, z: 8 };
        let saved = HostWorld::get_block_entity(&mut host, borrow_world(), pos)?;
        HostWorld::remove_block_entity(&mut host, borrow_world(), pos)?;
        let entity = HostWorld::get_block_entity(&mut host, borrow_world(), pos)?;
        let nbt = HostWorld::get_block_entity_nbt(&mut host, borrow_world(), pos)?;
        let handle = host.add::<WitChunk>((world.clone(), Arc::downgrade(&chunk)))?;
        let relative = HostChunk::get_block_entity(&mut host, handle, pos)?;
        remove_restore_test_world(host, world, &folder).await?;

        assert!(saved.is_some());
        assert!(entity.is_none() && nbt.is_none() && relative.is_none());
        assert!(barrel_was_pending);
        for (result, pending, expected, has_custom_data, is_registered) in outcomes {
            assert!(result?.is_err());
            assert_eq!(pending, expected);
            assert!(!has_custom_data);
            assert!(!is_registered);
        }
        Ok(())
    }

    #[tokio::test]
    async fn wit_restore_replaces_raw_bedrock_actor_data_and_clears_legacy_custom_data()
    -> wasmtime::Result<()> {
        use pumpkin_world::{
            chunk::format::anvil::SingleChunkDataSerializer, level::ChunkSaveHook,
        };
        let (world, chunk, folder) = restore_test_world()?;
        let position = BlockPos::new(8, 64, 8);
        let bed = Block::RED_BED.default_state;
        chunk.set_block_absolute_y(8, 64, 8, bed.id);
        let was_vacant = world.get_live_block_entity(&position).is_none();

        let mut host = PluginHostState::new();
        let world_resource = host.add::<World>(world.clone())?;
        let mut nbt = test_record("minecraft:bed", position);
        nbt.put_int("RawMarker", 17);
        let mut custom_data = NbtCompound::new();
        custom_data.put_int("marker", 31);
        nbt.put_compound("BukkitValues", custom_data.clone());
        let first_result = restore_through_wit(&mut host, &world_resource, position, nbt);
        let first = world.get_live_block_entity(&position);
        let first_pending = pending_record(&chunk, &position);
        let first_custom = world
            .custom_block_entity_data
            .get(&position)
            .as_deref()
            .cloned();

        let mut nbt = test_record("minecraft:bed", position);
        nbt.put_int("RawMarker", 29);
        let second_result = restore_through_wit(&mut host, &world_resource, position, nbt);
        let second = world.get_live_block_entity(&position);
        let bytes = pumpkin::plugin::world::HostWorld::get_block_entity_nbt(
            &mut host,
            Resource::new_borrow(world_resource.rep()),
            WitBlockPos { x: 8, y: 64, z: 8 },
        )?
        .ok_or_else(|| wasmtime::Error::msg("missing live WIT record"))?;
        let mut cursor = std::io::Cursor::new(bytes.as_slice());
        let live = Nbt::read_unnamed(&mut pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        ))?
        .root_tag;
        world.before_chunk_save(&chunk, true);
        let reopened = ChunkData::from_bytes(&chunk.to_pump_bytes()?, position.chunk_position())?;
        let second_pending = pending_record(&reopened, &position);
        let has_custom_data = world.custom_block_entity_data.contains_key(&position);
        remove_restore_test_world(host, world, &folder).await?;

        assert!(!bed.has_block_entity());
        assert!(was_vacant);
        assert!(first_result?.is_ok());
        let first = first.ok_or_else(|| wasmtime::Error::msg("missing restored bed"))?;
        let pending =
            first_pending.ok_or_else(|| wasmtime::Error::msg("missing restored bed record"))?;
        assert_eq!(pending.get_int("RawMarker"), Some(17));
        assert_eq!(
            pending.get_compound("PumpkinCustomData"),
            Some(&custom_data)
        );
        assert!(!pending.child_tags.contains_key("BukkitValues"));
        assert_eq!(first_custom.as_ref(), Some(&custom_data));

        assert!(second_result?.is_ok());
        let second = second.ok_or_else(|| wasmtime::Error::msg("missing replacement bed"))?;
        assert!(!Arc::ptr_eq(&first, &second));
        let pending =
            second_pending.ok_or_else(|| wasmtime::Error::msg("missing replacement bed record"))?;
        assert_eq!(live, pending);
        assert_eq!(pending.get_int("RawMarker"), Some(29));
        assert!(!pending.child_tags.contains_key("BukkitValues"));
        assert!(!pending.child_tags.contains_key("PumpkinCustomData"));
        assert!(!has_custom_data);
        Ok(())
    }
    use crate::pumpkin::plugin::common::BlockPos as WitBlockPos;
    use crate::pumpkin::plugin::world::{Chunk as WitChunk, World};
    use crate::state::PluginHostState;
    use pumpkin_util::math::position::BlockPos;
    use wasmtime::component::Resource;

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
