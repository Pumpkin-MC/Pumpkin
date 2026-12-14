//! Carries generated spawns to the world without registering entities on generation workers.
//! Pending records stay with the chunk until gameplay code adds them to the world.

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

pub(crate) fn store(tags: &mut NbtCompound, entities: Vec<GeneratedEntity>) {
    if entities.is_empty() {
        return;
    }
    let records = entities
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

pub(crate) fn take(tags: &mut NbtCompound) -> Vec<GeneratedEntity> {
    let Some(NbtTag::List(records)) = tags.child_tags.remove(GENERATION_ENTITIES) else {
        return Vec::new();
    };
    records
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
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    #[test]
    fn generated_spawns_survive_both_chunk_formats_until_activation() {
        let chunk = ChunkData::empty(0, 0);
        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:cow".to_owned());
        chunk
            .generation_entities
            .lock()
            .unwrap()
            .push(GeneratedEntity {
                nbt: entity,
                biome: &Biome::PLAINS,
                spawn: GenerationSpawn::Mob { group: 7 },
            });
        for bytes in [
            chunk.internal_to_bytes(),
            chunk.internal_to_pump_bytes().expect("chunk saves"),
        ] {
            let restored = ChunkData::internal_from_bytes(&bytes, Vector2::new(0, 0)).unwrap();
            let entities = restored.take_generated_entities();
            assert_eq!(entities.len(), 1);
            assert_eq!(entities[0].nbt.get_string("id"), Some("minecraft:cow"));
            assert_eq!(entities[0].biome.id, Biome::PLAINS.id);
            assert!(matches!(
                entities[0].spawn,
                GenerationSpawn::Mob { group: 7 }
            ));
            assert!(restored.dirty.load(std::sync::atomic::Ordering::Acquire));
            let consumed =
                ChunkData::internal_from_bytes(&restored.internal_to_bytes(), Vector2::new(0, 0))
                    .unwrap();
            assert!(consumed.take_generated_entities().is_empty());
        }
    }
}
