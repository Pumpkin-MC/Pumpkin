use std::borrow::Cow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::InstrumentImpl;
use pumpkin_data::entity::EntityType;
use pumpkin_data::instrument::Instrument;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::clamp_angle;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::RandomImpl;
use pumpkin_util::random::legacy_rand::LegacyRand;
use rand::RngExt;

use crate::entity::{
    Entity, EntityBase,
    ageable::{AgeableData, AgeableMob},
    ai::brain::{Brain, memory::PackedMemories},
    ai::pathfinder::node::PathType,
    custom_sound::CustomSound,
    item::ItemEntity,
    mob::{
        Mob, MobEntity,
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
    passive::animal::{self, Animal},
    player::Player,
};
use crate::item::items::bucket::fill_bucket_stack;
use crate::world::World;

mod ai;

pub const GOAT_FALL_DAMAGE_REDUCTION: i32 = 10;
pub const GOAT_SCREAMING_CHANCE: f64 = 0.02;
pub const UNIHORN_CHANCE: f32 = 0.1;

const ADULT_ATTACK_DAMAGE: f64 = 2.0;
const BABY_ATTACK_DAMAGE: f64 = 1.0;
const MAX_HEAD_Y_ROT: f32 = 15.0;

const DEFAULT_IS_SCREAMING: bool = false;
const DEFAULT_HAS_LEFT_HORN: bool = true;
const DEFAULT_HAS_RIGHT_HORN: bool = true;

pub struct GoatEntity {
    pub mob_entity: MobEntity,
    pub ageable_data: AgeableData,
    pub is_screaming: AtomicBool,
    pub has_left_horn: AtomicBool,
    pub has_right_horn: AtomicBool,
}

impl GoatEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        let navigator = mob_entity
            .navigator
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        navigator.set_can_float(true);
        navigator.set_pathfinding_malus(PathType::PowderSnow, -1.0);
        navigator.set_pathfinding_malus(PathType::DangerPowderSnow, -1.0);
        Arc::new(Self {
            mob_entity,
            ageable_data: AgeableData::default(),
            is_screaming: AtomicBool::new(DEFAULT_IS_SCREAMING),
            has_left_horn: AtomicBool::new(DEFAULT_HAS_LEFT_HORN),
            has_right_horn: AtomicBool::new(DEFAULT_HAS_RIGHT_HORN),
        })
    }

    #[must_use]
    pub fn is_screaming(&self) -> bool {
        self.is_screaming.load(Ordering::Relaxed)
    }

    pub fn set_screaming(&self, screaming: bool) {
        self.is_screaming.store(screaming, Ordering::Relaxed);
        self.get_entity().set_synced_data(
            pumpkin_data::tracked_data::goat::DATA_IS_SCREAMING_GOAT,
            screaming,
        );
    }

    #[must_use]
    pub fn has_left_horn(&self) -> bool {
        self.has_left_horn.load(Ordering::Relaxed)
    }

    pub fn set_has_left_horn(&self, has_horn: bool) {
        self.has_left_horn.store(has_horn, Ordering::Relaxed);
        self.get_entity().set_synced_data(
            pumpkin_data::tracked_data::goat::DATA_HAS_LEFT_HORN,
            has_horn,
        );
    }

    #[must_use]
    pub fn has_right_horn(&self) -> bool {
        self.has_right_horn.load(Ordering::Relaxed)
    }

    pub fn set_has_right_horn(&self, has_horn: bool) {
        self.has_right_horn.store(has_horn, Ordering::Relaxed);
        self.get_entity().set_synced_data(
            pumpkin_data::tracked_data::goat::DATA_HAS_RIGHT_HORN,
            has_horn,
        );
    }

    /// Deterministically creates a horn item from the goat's screaming status and UUID hash.
    #[must_use]
    pub fn create_horn(&self) -> ItemStack {
        let mut stack = ItemStack::new(1, &Item::GOAT_HORN);
        let instrument_ids = if self.is_screaming() {
            tag::Instrument::MINECRAFT_SCREAMING_GOAT_HORNS.1
        } else {
            tag::Instrument::MINECRAFT_REGULAR_GOAT_HORNS.1
        };
        if instrument_ids.is_empty() {
            return stack;
        }
        let seed = java_uuid_hash_code(self.get_entity().entity_uuid) as i64 as u64;
        let mut rng = LegacyRand::from_seed(seed);
        let idx = rng.next_bounded_i32(instrument_ids.len() as i32) as usize;
        if let Some(instrument) = Instrument::all().get(usize::from(instrument_ids[idx])) {
            stack.set_data_component(InstrumentImpl {
                instrument: Cow::Borrowed(instrument.asset_id()),
            });
        }
        stack
    }

    /// Drops one remaining horn from an adult goat, returning `true` if a horn was dropped.
    pub fn drop_horn(&self) -> bool {
        if self.is_baby() {
            return false;
        }
        let has_left = self.has_left_horn();
        let has_right = self.has_right_horn();
        if !has_left && !has_right {
            return false;
        }

        let drop_left = if !has_left {
            false
        } else if !has_right {
            true
        } else {
            self.get_random().random::<bool>()
        };
        if drop_left {
            self.set_has_left_horn(false);
        } else {
            self.set_has_right_horn(false);
        }

        let entity = self.get_entity();
        let world = entity.world.load_full();
        let pos = entity.pos.load();
        let stack = self.create_horn();
        let mut rng = self.get_random();
        let velocity = Vector3::new(
            f64::from(rng.random_range(-0.2f32..0.2f32)),
            f64::from(rng.random_range(0.3f32..0.7f32)),
            f64::from(rng.random_range(-0.2f32..0.2f32)),
        );
        let item_entity_base = Entity::new(world.clone(), pos, &EntityType::ITEM);
        if world.fire_item_spawn_event(&item_entity_base, &stack) {
            let item_entity = Arc::new(ItemEntity::new_with_velocity(
                item_entity_base,
                stack,
                velocity,
                ItemEntity::DEFAULT_PICKUP_DELAY,
            ));
            world.spawn_entity(item_entity);
        }
        true
    }
}

const fn java_uuid_hash_code(uuid: uuid::Uuid) -> i32 {
    let raw = uuid.as_u128();
    let msb = (raw >> 64) as u64;
    let lsb = raw as u64;
    let hilo = msb ^ lsb;
    ((hilo >> 32) ^ hilo) as i32
}

impl AgeableMob for GoatEntity {
    fn get_ageable_data(&self) -> &AgeableData {
        &self.ageable_data
    }

    fn age_boundary_reached(&self) {
        let attack_damage = if self.is_baby() {
            BABY_ATTACK_DAMAGE
        } else {
            ADULT_ATTACK_DAMAGE
        };
        self.mob_entity
            .living_entity
            .set_attribute_base(&Attributes::ATTACK_DAMAGE, attack_damage);
    }
}

impl Animal for GoatEntity {
    fn play_eating_sound(&self) {
        let sound = if self.is_screaming() {
            Sound::EntityGoatScreamingEat
        } else {
            Sound::EntityGoatEat
        };
        let pitch = 0.8 + self.get_random().random::<f32>() * 0.4;
        self.play_entity_sound(sound, 1.0, pitch);
    }

    fn is_food(&self, item_stack: &ItemStack) -> bool {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_GOAT_FOOD)
    }

    fn get_breed_offspring(&self, partner: &dyn EntityBase) -> Arc<dyn EntityBase> {
        let entity = self.get_entity();
        let offspring = Self::new(Entity::new(
            entity.world.load_full(),
            entity.pos.load(),
            &EntityType::GOAT,
        ));
        offspring
            .mob_entity
            .with_brain(offspring.as_ref(), |brain| {
                ai::init_memories(brain, offspring.as_ref());
            });
        let mut rng = self.get_random();
        let selected_parent = if rng.random::<bool>() {
            Some(self)
        } else {
            partner.cast_any().downcast_ref::<Self>()
        };
        let baby_is_screaming = selected_parent.is_some_and(Self::is_screaming)
            || rng.random::<f64>() < GOAT_SCREAMING_CHANCE;
        offspring.set_screaming(baby_is_screaming);
        offspring
    }
}

impl CustomSound for GoatEntity {
    fn death_sound(&self) -> Option<Sound> {
        Some(if self.is_screaming() {
            Sound::EntityGoatScreamingDeath
        } else {
            Sound::EntityGoatDeath
        })
    }

    fn hurt_sound(&self) -> Option<Sound> {
        Some(if self.is_screaming() {
            Sound::EntityGoatScreamingHurt
        } else {
            Sound::EntityGoatHurt
        })
    }
}

impl Mob for GoatEntity {
    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        ai::make_brain(self, packed)
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.mob_entity.tick_brain(self);
        self.mob_entity.with_brain(self, ai::update_activity);
    }

    fn get_max_head_rotation(&self) -> f32 {
        MAX_HEAD_Y_ROT
    }

    /// Vanilla `Goat.setYHeadRot`: keeps head yaw clamped within `MAX_HEAD_Y_ROT` of `body_yaw`.
    fn post_tick(&self) {
        let entity = self.get_entity();
        entity.head_yaw.store(clamp_angle(
            entity.head_yaw.load(),
            entity.body_yaw.load(),
            MAX_HEAD_Y_ROT,
        ));
    }

    fn calculate_fall_damage(&self, fall_distance: f64, damage_modifier: f32) -> i32 {
        self.mob_entity
            .living_entity
            .base_fall_damage(fall_distance, damage_modifier)
            - GOAT_FALL_DAMAGE_REDUCTION
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(if self.is_screaming() {
            Sound::EntityGoatScreamingAmbient
        } else {
            Sound::EntityGoatAmbient
        })
    }

    fn get_ambient_sound_interval(&self) -> i32 {
        animal::DEFAULT_AMBIENT_SOUND_INTERVAL
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityGoatStep, 0.15, 1.0);
    }

    fn finalize_spawn(
        &self,
        _world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        let mut rng = self.get_random();
        self.mob_entity
            .with_brain(self, |brain| ai::init_memories(brain, self));
        self.set_screaming(rng.random::<f64>() < GOAT_SCREAMING_CHANCE);
        self.age_boundary_reached();
        if !self.is_baby() && rng.random::<f32>() < UNIHORN_CHANCE {
            if rng.random::<bool>() {
                self.set_has_left_horn(false);
            } else {
                self.set_has_right_horn(false);
            }
        }
        self.finalize_spawn_super(group_data)
    }

    fn as_ageable(&self) -> Option<&dyn AgeableMob> {
        Some(self)
    }

    fn as_animal(&self) -> Option<&dyn Animal> {
        Some(self)
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("IsScreamingGoat", self.is_screaming());
        nbt.put_bool("HasLeftHorn", self.has_left_horn());
        nbt.put_bool("HasRightHorn", self.has_right_horn());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_screaming(
            nbt.get_bool("IsScreamingGoat")
                .unwrap_or(DEFAULT_IS_SCREAMING),
        );
        self.set_has_left_horn(nbt.get_bool("HasLeftHorn").unwrap_or(DEFAULT_HAS_LEFT_HORN));
        self.set_has_right_horn(
            nbt.get_bool("HasRightHorn")
                .unwrap_or(DEFAULT_HAS_RIGHT_HORN),
        );
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_init_data_tracker(&self) {
        let entity = self.get_entity();
        if self.is_baby() {
            entity.set_synced_data(pumpkin_data::tracked_data::goat::DATA_BABY_ID, true);
        }
        entity.set_synced_data(
            pumpkin_data::tracked_data::goat::DATA_IS_SCREAMING_GOAT,
            self.is_screaming(),
        );
        entity.set_synced_data(
            pumpkin_data::tracked_data::goat::DATA_HAS_LEFT_HORN,
            self.has_left_horn(),
        );
        entity.set_synced_data(
            pumpkin_data::tracked_data::goat::DATA_HAS_RIGHT_HORN,
            self.has_right_horn(),
        );
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        if item_stack.get_item() == &Item::BUCKET && !self.is_baby() {
            let sound = if self.is_screaming() {
                Sound::EntityGoatScreamingMilk
            } else {
                Sound::EntityGoatMilk
            };
            self.get_entity().world.load().play_sound_expect(
                player,
                sound,
                SoundCategory::Players,
                &player.position(),
            );
            fill_bucket_stack(item_stack, player, &Item::MILK_BUCKET);
            return true;
        }

        self.animal_interact(player, item_stack)
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::attributes::Attributes;
    use pumpkin_data::data_component_impl::InstrumentImpl;
    use pumpkin_data::entity::EntityType;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::vector3::Vector3;
    use uuid::Uuid;

    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::world::World;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn spawn_goat(world: &Arc<World>) -> Arc<GoatEntity> {
        GoatEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::GOAT,
        ))
    }

    #[tokio::test]
    async fn create_horn_selects_instrument_deterministically_from_uuid() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);

        let fixed_uuid = Uuid::from_u128(0x0123_4567_89ab_cdef_fedc_ba98_7654_3210);
        let first = GoatEntity::new(Entity::from_uuid(
            fixed_uuid,
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::GOAT,
        ));
        let second = GoatEntity::new(Entity::from_uuid(
            fixed_uuid,
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::GOAT,
        ));

        let regular_1 = first
            .create_horn()
            .get_data_component::<InstrumentImpl>()
            .map(|c| c.instrument.to_string());
        let regular_2 = second
            .create_horn()
            .get_data_component::<InstrumentImpl>()
            .map(|c| c.instrument.to_string());
        first.set_screaming(true);
        let screaming = first
            .create_horn()
            .get_data_component::<InstrumentImpl>()
            .map(|c| c.instrument.to_string());

        world.level.shutdown().await;

        assert_eq!(regular_1, regular_2);
        assert!(
            regular_1
                .as_deref()
                .is_some_and(|id| id.starts_with("minecraft:")),
            "regular horn should carry a valid namespaced instrument"
        );
        assert!(
            screaming
                .as_deref()
                .is_some_and(|id| id.starts_with("minecraft:")),
            "screaming horn should carry a valid namespaced instrument"
        );
        assert_ne!(regular_1, screaming);
        Ok(())
    }

    #[tokio::test]
    async fn drop_horn_requires_adult_and_exhausts_both_horns() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let goat = spawn_goat(&world);

        goat.set_baby(true);
        let dropped_as_baby = goat.drop_horn();
        goat.set_baby(false);

        let first_drop = goat.drop_horn();
        let after_first = (goat.has_left_horn(), goat.has_right_horn());
        let second_drop = goat.drop_horn();
        let after_second = (goat.has_left_horn(), goat.has_right_horn());
        let third_drop = goat.drop_horn();

        world.level.shutdown().await;

        assert!(!dropped_as_baby);
        assert!(first_drop);
        assert_ne!(after_first.0, after_first.1);
        assert!(second_drop);
        assert_eq!(after_second, (false, false));
        assert!(!third_drop);
        Ok(())
    }

    #[tokio::test]
    async fn age_boundary_and_fall_damage_follow_vanilla() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let goat = spawn_goat(&world);

        let adult_damage = goat
            .mob_entity
            .living_entity
            .get_attribute_base(&Attributes::ATTACK_DAMAGE);
        goat.set_baby(true);
        let baby_damage = goat
            .mob_entity
            .living_entity
            .get_attribute_base(&Attributes::ATTACK_DAMAGE);
        goat.set_baby(false);
        let regrown_damage = goat
            .mob_entity
            .living_entity
            .get_attribute_base(&Attributes::ATTACK_DAMAGE);

        let fall_12 = goat.calculate_fall_damage(12.0, 1.0);
        let fall_15 = goat.calculate_fall_damage(15.0, 1.0);

        world.level.shutdown().await;

        assert_eq!(adult_damage, ADULT_ATTACK_DAMAGE);
        assert_eq!(baby_damage, BABY_ATTACK_DAMAGE);
        assert_eq!(regrown_damage, ADULT_ATTACK_DAMAGE);
        assert!(fall_12 <= 0);
        assert_eq!(fall_15, 2);
        Ok(())
    }

    #[tokio::test]
    async fn nbt_round_trips_goat_flags_and_restores_defaults() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let goat = spawn_goat(&world);

        goat.set_screaming(true);
        goat.set_has_left_horn(false);
        goat.set_has_right_horn(true);
        let mut nbt = NbtCompound::new();
        goat.mob_write_nbt(&mut nbt);

        let restored = spawn_goat(&world);
        restored.mob_read_nbt(&nbt);
        let restored_state = (
            restored.is_screaming(),
            restored.has_left_horn(),
            restored.has_right_horn(),
        );

        restored.mob_read_nbt(&NbtCompound::new());
        let default_state = (
            restored.is_screaming(),
            restored.has_left_horn(),
            restored.has_right_horn(),
        );

        world.level.shutdown().await;

        assert_eq!(restored_state, (true, false, true));
        assert_eq!(default_state, (false, true, true));
        Ok(())
    }
}
