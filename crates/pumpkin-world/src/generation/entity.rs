//! Carries generated spawns to the world without registering entities on generation workers.
//! Terrain keeps a recovery copy until the entity file contains the finalized spawns.

use pumpkin_data::chunk::Biome;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

const GENERATION_ENTITIES: &str = "PumpkinGenerationEntities";

/// Data needed when a generated entity is added to the world.
#[derive(Clone)]
pub enum GenerationSpawn {
    /// Members of a mob group share finalization data when added to the world.
    Mob { group: u32 },
    /// Structure templates decide whether to finalize the entity when it is added.
    Structure { finalize: bool },
}

/// A generated entity that has not yet been added to the active entity list.
/// NBT lets the chunk save it independently of the entity state used during gameplay.
#[derive(Clone)]
pub struct GeneratedEntity {
    pub nbt: NbtCompound,
    pub biome: &'static Biome,
    pub spawn: GenerationSpawn,
}

const GENERATION_BATCH: &str = "PumpkinGenerationBatch";

/// Generation produces one batch per chunk. Structure entities get new UUIDs
/// when spawned, so the entity file records which batch it has already applied.
#[derive(Clone, Default)]
pub(crate) struct GenerationBatch {
    pub id: u64,
    pub entities: Vec<GeneratedEntity>,
}

impl GenerationBatch {
    pub fn new(seed: u64, x: i32, z: i32, entities: Vec<GeneratedEntity>) -> Self {
        Self {
            // Zero means no batch. One is reserved for chunks saved before batch IDs.
            id: if entities.is_empty() {
                0
            } else {
                // The entity file can outlive the first terrain write. Regenerating
                // that chunk must result in the same ID, even with new mob UUIDs.
                pumpkin_util::random::get_large_feature_seed(seed, x, z)
                    .wrapping_add(2)
                    .max(2)
            },
            entities,
        }
    }
}

pub(crate) fn store(tags: &mut NbtCompound, batch: GenerationBatch) {
    if batch.entities.is_empty() {
        return;
    }
    tags.put_long(GENERATION_BATCH, batch.id as i64);
    let records = batch
        .entities
        .into_iter()
        .map(|entity| {
            let mut record = NbtCompound::new();
            record.put_compound("Entity", entity.nbt);
            record.put_string("Biome", entity.biome.registry_id.to_owned());
            match entity.spawn {
                GenerationSpawn::Mob { group } => record.put_int("Group", group as i32),
                GenerationSpawn::Structure { finalize } => record.put_bool("Finalize", finalize),
            }
            NbtTag::Compound(record)
        })
        .collect();
    tags.put_list(GENERATION_ENTITIES, records);
}

pub(crate) fn take(tags: &mut NbtCompound) -> GenerationBatch {
    let id = match tags.child_tags.remove(GENERATION_BATCH) {
        Some(NbtTag::Long(id)) if id != 0 => id as u64,
        _ => 1,
    };
    let Some(NbtTag::List(records)) = tags.child_tags.remove(GENERATION_ENTITIES) else {
        return GenerationBatch::default();
    };
    let entities = records
        .into_iter()
        .filter_map(|record| {
            let NbtTag::Compound(mut record) = record else {
                return None;
            };
            let biome = Biome::from_name(record.get_string("Biome")?)?;
            let spawn = record.get_int("Group").map_or_else(
                || GenerationSpawn::Structure {
                    finalize: record.get_bool("Finalize").unwrap_or(false),
                },
                |group| GenerationSpawn::Mob {
                    group: group as u32,
                },
            );
            let NbtTag::Compound(nbt) = record.child_tags.remove("Entity")? else {
                return None;
            };
            Some(GeneratedEntity { nbt, biome, spawn })
        })
        .collect();
    GenerationBatch { id, entities }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{ChunkData, ChunkEntityData, format::anvil::SingleChunkDataSerializer};
    use pumpkin_util::math::vector2::Vector2;

    fn terrain(seed: u64) -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let mut cow = NbtCompound::new();
        cow.put_string("id", "minecraft:cow".to_owned());
        *chunk.generation_entities.lock().unwrap() = GenerationBatch::new(
            seed,
            0,
            0,
            vec![
                GeneratedEntity {
                    nbt: cow,
                    biome: &Biome::PLAINS,
                    spawn: GenerationSpawn::Mob { group: 7 },
                },
                GeneratedEntity {
                    nbt: NbtCompound::new(),
                    biome: &Biome::PLAINS,
                    spawn: GenerationSpawn::Structure { finalize: true },
                },
            ],
        );
        chunk
    }

    #[test]
    fn terrain_saved_before_entities_retains_the_pending_batch() {
        let chunk = terrain(0);
        let entities = ChunkEntityData::default();
        let before = entities.to_bytes().unwrap();
        let (batch, spawns) = chunk.pending_generated_entities(&entities).unwrap();
        entities.finish_generation(batch, spawns.into_iter().map(|spawn| spawn.nbt).collect());
        assert!(chunk.pending_generated_entities(&entities).is_none());
        let pos = Vector2::new(0, 0);
        let previous = ChunkEntityData::from_bytes(&before, pos).unwrap();
        for bytes in [
            chunk.internal_to_bytes().unwrap(),
            chunk.internal_to_pump_bytes().unwrap(),
        ] {
            let restored = ChunkData::internal_from_bytes(&bytes, pos).unwrap();
            let (id, pending) = restored.pending_generated_entities(&previous).unwrap();
            assert_eq!(id, batch);
            assert_eq!(pending.len(), 2);
            assert_eq!(pending[0].nbt.get_string("id"), Some("minecraft:cow"));
            assert_eq!(pending[0].biome.id, Biome::PLAINS.id);
            assert!(matches!(
                pending[0].spawn,
                GenerationSpawn::Mob { group: 7 }
            ));
            assert!(matches!(
                pending[1].spawn,
                GenerationSpawn::Structure { finalize: true }
            ));
        }
    }

    #[tokio::test]
    async fn entity_file_sync_releases_the_terrain_copy() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::{chunk::io::Dirtiable, level::Level};
        use pumpkin_config::world::LevelConfig;
        use pumpkin_data::dimension::Dimension;
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let open = || {
            Level::from_root_folder(
                &LevelConfig::default(),
                folder.path().to_path_buf(),
                0,
                Dimension::OVERWORLD,
            )
        };
        let level = open()?;
        let chunk = Arc::new(terrain(0));
        let pos = Vector2::new(0, 0);
        level.loaded_chunks.insert(pos, chunk.clone());
        chunk.mark_dirty(true);
        level
            .save_terrain_chunks(vec![(pos, chunk.clone())])
            .await?;
        let entities = level.get_entity_chunk(pos).await;
        let (batch, pending) = chunk.pending_generated_entities(&entities).unwrap();
        entities.finish_generation(batch, pending.into_iter().map(|spawn| spawn.nbt).collect());
        level.write_entity_chunks(vec![(pos, entities)]).await;
        assert!(
            chunk
                .pending_generated_entities(&ChunkEntityData::default())
                .is_none()
        );
        level.save_terrain_chunks(vec![(pos, chunk)]).await?;
        // A completed batch should no longer require a world hook at shutdown.
        level.close_storage().await?;

        let reopened = open()?;
        let saved = reopened.get_entity_chunk(pos).await;
        assert_eq!(saved.data.lock().unwrap().len(), 2);
        assert!(terrain(0).pending_generated_entities(&saved).is_none());
        reopened.shutdown().await;
        Ok(())
    }

    #[test]
    fn saved_entities_prevent_replay_from_stale_terrain() {
        let chunk = terrain(0);
        let pos = Vector2::new(0, 0);
        let stale = chunk.internal_to_bytes().unwrap();
        let entities = ChunkEntityData::default();
        let (batch, spawns) = chunk.pending_generated_entities(&entities).unwrap();
        entities.finish_generation(batch, spawns.into_iter().map(|spawn| spawn.nbt).collect());
        let restored = ChunkData::internal_from_bytes(&stale, pos).unwrap();
        let saved = ChunkEntityData::from_bytes(&entities.to_bytes().unwrap(), pos).unwrap();
        assert_eq!(saved.data.lock().unwrap().len(), 2);
        assert!(restored.pending_generated_entities(&saved).is_none());

        // Leaving the chunk must not bring the mobs back on the next load.
        saved.data.lock().unwrap().clear();
        let empty = ChunkEntityData::from_bytes(&saved.to_bytes().unwrap(), pos).unwrap();
        assert!(restored.pending_generated_entities(&empty).is_none());
        assert!(terrain(0).pending_generated_entities(&empty).is_none());
        assert!(terrain(1).pending_generated_entities(&empty).is_some());
        restored.clear_generated_entities(batch);
        let cleaned =
            ChunkData::internal_from_bytes(&restored.internal_to_bytes().unwrap(), pos).unwrap();
        assert!(
            cleaned
                .pending_generated_entities(&ChunkEntityData::default())
                .is_none()
        );
    }
}
