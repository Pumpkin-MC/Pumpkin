use std::{cmp::Reverse, collections::HashMap, sync::Arc};

use pumpkin_data::entity::EntityType;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use rand::RngExt;
use uuid::Uuid;

use super::WardenEntity;
use crate::entity::EntityBase;

const CONVERSION_DELAY: i32 = 2;
const MAX_ANGER: i32 = 150;
pub(super) const AGITATED: i32 = 40;
pub(super) const ANGRY: i32 = 80;

struct Suspect {
    entity: Arc<dyn EntityBase>,
    anger: i32,
}

pub(super) struct AngerManagement {
    suspects: Vec<Suspect>,
    unresolved: HashMap<Uuid, i32>,
    conversion_delay: i32,
}

impl Default for AngerManagement {
    fn default() -> Self {
        Self {
            suspects: Vec::new(),
            unresolved: HashMap::new(),
            conversion_delay: rand::rng().random_range(0..=CONVERSION_DELAY),
        }
    }
}

impl AngerManagement {
    fn sort(&mut self) {
        self.suspects.sort_by_key(|s| {
            Reverse((
                s.anger >= ANGRY,
                s.entity.get_entity().entity_type == &EntityType::PLAYER,
                s.anger,
            ))
        });
    }

    pub(super) fn active_anger(&self, target: Option<&dyn EntityBase>) -> i32 {
        if let Some(target) = target {
            return self
                .suspects
                .iter()
                .find(|s| s.entity.get_entity().entity_id == target.get_entity().entity_id)
                .map_or(0, |s| s.anger);
        }
        self.suspects.iter().map(|s| s.anger).max().unwrap_or(0)
    }

    pub(super) fn active_entity(&self, warden: &WardenEntity) -> Option<Arc<dyn EntityBase>> {
        self.suspects
            .iter()
            .find(|s| warden.can_target_entity(s.entity.as_ref()))
            .map(|s| s.entity.clone())
    }

    pub(super) fn clear(&mut self, entity: &dyn EntityBase) {
        self.suspects
            .retain(|s| s.entity.get_entity().entity_id != entity.get_entity().entity_id);
    }

    pub(super) fn proposed(&self, target: &dyn EntityBase, amount: i32) -> (i32, i32) {
        let entity = target.get_entity();
        if let Some(s) = self
            .suspects
            .iter()
            .find(|s| s.entity.get_entity().entity_id == entity.entity_id)
        {
            return (s.anger, s.anger.wrapping_add(amount).min(MAX_ANGER));
        }
        // Java caps the live increment before merging a previously saved suspect.
        let saved = self
            .unresolved
            .get(&entity.entity_uuid)
            .copied()
            .unwrap_or(0);
        (saved, amount.min(MAX_ANGER).wrapping_add(saved))
    }

    pub(super) fn set(&mut self, target: Arc<dyn EntityBase>, anger: i32) {
        let entity = target.get_entity();
        if let Some(s) = self
            .suspects
            .iter_mut()
            .find(|s| s.entity.get_entity().entity_id == entity.entity_id)
        {
            s.anger = anger;
        } else {
            self.unresolved.remove(&entity.entity_uuid);
            self.suspects.push(Suspect {
                entity: target,
                anger,
            });
        }
        self.sort();
    }

    pub(super) fn tick(&mut self, warden: &WardenEntity) {
        self.conversion_delay -= 1;
        if self.conversion_delay <= 0 {
            self.conversion_delay = CONVERSION_DELAY;
            let world = warden.get_entity().world.load();
            self.unresolved.retain(|uuid, anger| {
                let Some(entity) = world.get_entity_by_uuid(*uuid) else {
                    return true;
                };
                self.suspects.push(Suspect {
                    entity,
                    anger: *anger,
                });
                false
            });
        }
        self.unresolved.retain(|_, anger| {
            *anger -= 1;
            *anger > 0
        });
        self.suspects.retain_mut(|s| {
            if s.anger <= 1 {
                return false;
            }
            s.anger -= 1;
            let entity = s.entity.get_entity();
            if let Some(reason) = entity.removal_reason.load() {
                if !reason.should_destroy() {
                    self.unresolved.insert(entity.entity_uuid, s.anger);
                }
                return false;
            }
            warden.can_target_entity(s.entity.as_ref())
        });
        self.sort();
    }

    pub(super) fn read(nbt: &NbtCompound) -> Self {
        let mut state = Self::default();
        if let Some(list) = nbt
            .get_compound("anger")
            .and_then(|anger| anger.get_list("suspects"))
        {
            for tag in list {
                if let Some(pair) = tag.extract_compound()
                    && let Some(uuid) = pair.get_uuid("uuid")
                    && let Some(anger) = pair.get_int("anger").filter(|value| *value >= 0)
                {
                    state.unresolved.insert(uuid, anger);
                } else {
                    // The lenient field wraps the entire list, not individual entries.
                    state.unresolved.clear();
                    break;
                }
            }
        }
        state
    }

    pub(super) fn write(&self, nbt: &mut NbtCompound) {
        let pairs = self
            .suspects
            .iter()
            .map(|s| (s.entity.get_entity().entity_uuid, s.anger))
            .chain(self.unresolved.iter().map(|(&id, &anger)| (id, anger)))
            .map(|(id, anger)| {
                let mut pair = NbtCompound::new();
                pair.put_uuid("uuid", id);
                pair.put_int("anger", anger);
                NbtTag::Compound(pair)
            })
            .collect();
        let mut anger = NbtCompound::new();
        anger.put_list("suspects", pairs);
        nbt.put_compound("anger", anger);
    }
}
