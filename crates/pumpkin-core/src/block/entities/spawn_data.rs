use std::{ops::RangeInclusive, sync::Arc};

use pumpkin_data::{data_component_impl::EquipmentSlot, entity::EntityType};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{
    Difficulty,
    identifier::Identifier,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::{
    entity::{EntityBase, mob::equipment::get_equipment_slot_for_item},
    world::{World, loot::LootContextParameters},
};

pub(super) fn load_spawner_entity(
    ty: &'static EntityType,
    pos: Vector3<f64>,
    tag: &NbtCompound,
    world: &Arc<World>,
) -> Option<Arc<dyn EntityBase>> {
    let peaceful = world.level_info.load().difficulty == Difficulty::Peaceful;
    let allowed =
        |ty: &EntityType| ty != &EntityType::PLAYER && (!peaceful || ty.allowed_in_peaceful);
    allowed(ty)
        .then(|| crate::entity::r#type::load_entity_with_passengers(ty, pos, tag, world, &allowed))
}

#[derive(Clone, Debug, Default)]
pub struct SpawnData {
    pub entity: NbtCompound,
    pub custom_spawn_rules: Option<CustomSpawnRules>,
    pub equipment: Option<EquipmentTable>,
}

impl SpawnData {
    pub fn from_entity_type(ty: &'static EntityType) -> Self {
        let mut data = Self::default();
        data.set_entity(ty, None);
        data
    }

    pub fn set_entity(&mut self, ty: &'static EntityType, data: Option<&NbtCompound>) {
        if let Some(tag) = data {
            self.entity.merge(tag);
        }
        self.entity
            .put_string("id", format!("minecraft:{}", ty.resource_name));
    }

    pub fn entity_type(&self) -> Option<&'static EntityType> {
        EntityType::from_name(self.entity.get_string("id")?)
    }

    pub fn from_nbt(tag: &NbtCompound) -> Option<Self> {
        let mut entity = tag.get_compound("entity")?.clone();
        if let Some(id) = entity
            .get_string("id")
            .and_then(|s| Identifier::parse(s).ok())
        {
            entity.put_string("id", id.to_string());
        } else {
            entity.child_tags.remove("id");
        }
        let custom_spawn_rules = match tag.get("custom_spawn_rules") {
            Some(value) => Some(CustomSpawnRules::from_nbt(value.extract_compound()?)?),
            None => None,
        };
        let equipment = match tag.get("equipment") {
            Some(value) => Some(EquipmentTable::from_nbt(value.extract_compound()?)?),
            None => None,
        };
        Some(Self {
            entity,
            custom_spawn_rules,
            equipment,
        })
    }

    pub fn to_nbt(&self) -> NbtCompound {
        let mut tag = NbtCompound::new();
        tag.put_compound("entity", self.entity.clone());
        if let Some(rules) = &self.custom_spawn_rules {
            tag.put_compound("custom_spawn_rules", rules.to_nbt());
        }
        if let Some(table) = &self.equipment {
            tag.put_compound("equipment", table.to_nbt());
        }
        tag
    }
}

#[derive(Clone, Debug)]
pub struct CustomSpawnRules {
    block: RangeInclusive<i32>,
    sky: RangeInclusive<i32>,
}

impl CustomSpawnRules {
    const LIGHT_RANGE: RangeInclusive<i32> = 0..=15;

    fn interval(value: &NbtTag) -> Option<RangeInclusive<i32>> {
        if let Some(point) = value.as_numeric_int() {
            return Some(point..=point);
        }
        if let Some([low, high]) = value.extract_list() {
            return Some(low.as_numeric_int()?..=high.as_numeric_int()?);
        }
        if let Some([low, high]) = value.extract_int_array() {
            return Some(*low..=*high);
        }
        if let Some([low, high]) = value.extract_byte_array() {
            return Some(i32::from(*low)..=i32::from(*high));
        }
        if let Some([low, high]) = value.extract_long_array() {
            return Some(*low as i32..=*high as i32);
        }
        let bounds = value.extract_compound()?;
        Some(bounds.get_numeric_int("min_inclusive")?..=bounds.get_numeric_int("max_inclusive")?)
    }

    fn from_nbt(tag: &NbtCompound) -> Option<Self> {
        let limit = |key| {
            // The optional interval is lenient, but the light bounds are validated afterwards.
            let range = tag
                .get(key)
                .and_then(Self::interval)
                .filter(|r| !r.is_empty())
                .unwrap_or(Self::LIGHT_RANGE);
            (Self::LIGHT_RANGE.contains(range.start()) && Self::LIGHT_RANGE.contains(range.end()))
                .then_some(range)
        };
        Some(Self {
            block: limit("block_light_limit")?,
            sky: limit("sky_light_limit")?,
        })
    }

    fn to_nbt(&self) -> NbtCompound {
        let mut tag = NbtCompound::new();
        for (key, range) in [
            ("block_light_limit", &self.block),
            ("sky_light_limit", &self.sky),
        ] {
            if range.start() == range.end() {
                tag.put_int(key, *range.start());
            } else if *range != Self::LIGHT_RANGE {
                tag.put(key, NbtTag::IntArray(vec![*range.start(), *range.end()]));
            }
        }
        tag
    }

    pub fn is_valid_position(&self, world: &World, pos: &BlockPos) -> bool {
        self.block.contains(&i32::from(
            world.get_block_light_level(pos).unwrap_or_default(),
        )) && self.sky.contains(&world.get_effective_sky_brightness(pos))
    }
}

#[derive(Clone, Debug)]
pub struct EquipmentTable {
    loot_table: String,
    slot_drop_chances: Option<NbtTag>,
}

impl EquipmentTable {
    fn from_nbt(tag: &NbtCompound) -> Option<Self> {
        let loot_table = Identifier::parse(tag.get_string("loot_table")?)
            .ok()?
            .to_string();
        let slot_drop_chances = match tag.get("slot_drop_chances") {
            Some(chances) if let Some(chance) = chances.as_numeric_float() => Some(chance.into()),
            Some(chances) => {
                let mut slots = NbtCompound::new();
                for (name, chance) in &chances.extract_compound()?.child_tags {
                    EquipmentSlot::get_from_name(name)?;
                    slots.put_float(name, chance.as_numeric_float()?);
                }
                (!slots.child_tags.is_empty()).then_some(NbtTag::Compound(slots))
            }
            None => None,
        };
        Some(Self {
            loot_table,
            slot_drop_chances,
        })
    }

    fn to_nbt(&self) -> NbtCompound {
        let mut tag = NbtCompound::new();
        tag.put_string("loot_table", self.loot_table.clone());
        if let Some(chances) = &self.slot_drop_chances {
            tag.put("slot_drop_chances", chances.clone());
        }
        tag
    }

    pub fn equip(&self, world: &World, entity: &dyn EntityBase) {
        let (Some(mob), Some(table)) = (entity.get_mob(), world.get_loot_table(&self.loot_table))
        else {
            return;
        };
        let items = table.generate_loot_with_context(
            rand::random(),
            &LootContextParameters {
                world: Some(world),
                this_entity: Some(entity),
                position: Some(entity.get_entity().pos.load()),
                ..Default::default()
            },
        );
        let mut inserted = Vec::new();
        for mut item in items {
            let slot = get_equipment_slot_for_item(&item);
            if item.is_empty() || inserted.contains(&slot) {
                continue;
            }
            if !matches!(slot, EquipmentSlot::MainHand(_) | EquipmentSlot::OffHand(_)) {
                item.item_count = 1;
            }
            mob.get_mob_entity().set_item_slot(&slot, item);
            if let Some(chances) = &self.slot_drop_chances
                && let Some(chance) = chances.as_numeric_float().or_else(|| {
                    chances
                        .extract_compound()?
                        .get_numeric_float(slot.to_name())
                })
            {
                mob.get_mob_entity().set_drop_chance(&slot, chance);
            }
            inserted.push(slot);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::dimension::Dimension;

    #[tokio::test]
    async fn invalid_passengers_are_skipped_with_their_subtrees()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_difficulty(Difficulty::Peaceful);
        let pos = Vector3::new(8.0, 64.0, 8.0);
        let mut zombie = SpawnData::from_entity_type(&EntityType::ZOMBIE).entity;
        zombie.put_list(
            "Passengers",
            vec![SpawnData::from_entity_type(&EntityType::PIG).entity.into()],
        );
        let mut root = NbtCompound::new();
        root.put_list(
            "Passengers",
            vec![
                zombie.into(),
                SpawnData::from_entity_type(&EntityType::PLAYER)
                    .entity
                    .into(),
                SpawnData::from_entity_type(&EntityType::COW).entity.into(),
            ],
        );
        let pig = load_spawner_entity(&EntityType::PIG, pos, &root, &world).ok_or("missing pig")?;
        let entities = crate::entity::r#type::self_and_passengers(&pig);
        assert_eq!(entities.len(), 2);
        assert_eq!(entities[1].get_entity().entity_type, &EntityType::COW);
        assert!(load_spawner_entity(&EntityType::ZOMBIE, pos, &root, &world).is_none());
        Ok(())
    }
}
