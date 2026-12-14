use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use pumpkin_data::BlockState;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::environment_attribute::Activity;
use pumpkin_data::sound::Sound;
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::math::position::BlockPos;
use rand::RngExt;

use crate::entity::ai::brain::activity::ActivityData;
use crate::entity::ai::brain::behavior::{
    BehaviorControl, DoNothing, LookAtTargetSink, MoveToTargetSink, Timed, melee_attack,
    random_stroll, run_one, set_entity_look_target_sometimes,
    set_walk_target_from_attack_target_if_target_out_of_reach, set_walk_target_from_look_target,
    start_attacking, stop_attacking_if_target_invalid, utils,
};
use crate::entity::ai::brain::memory::{PackedMemories, types};
use crate::entity::ai::brain::sensing::{SensorType, is_entity_attackable};
use crate::entity::ai::brain::{Brain, BrainProvider, BrainTick};
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData};
use crate::entity::mob::{Mob, MobEntity, MobMetadata, hoglin_base, resolve_target_change};
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::entity::entity_target::TargetReason;
use crate::world::World;

const SENSOR_TYPES: [SensorType; 2] = [
    SensorType::NearestLivingEntities,
    SensorType::NearestPlayers,
];

const ACTIVITY_PRIORITY: [Activity; 2] = [Activity::Fight, Activity::Idle];

const BRAIN_PROVIDER: BrainProvider = BrainProvider {
    memory_types: &[],
    sensor_types: &SENSOR_TYPES,
    activities: get_activities,
};

pub struct ZoglinEntity {
    pub mob_entity: MobEntity,
    pub is_baby: AtomicBool,
    attack_animation_remaining_ticks: AtomicI32,
}

impl ZoglinEntity {
    pub const XP_REWARD: u32 = 5;
    const BABY_ATTACK_DAMAGE: f64 = 0.5;
    const ATTACK_INTERVAL: i32 = 40;
    const BABY_ATTACK_INTERVAL: i32 = 15;
    const ATTACK_DURATION: i32 = 200;
    const SPEED_MULTIPLIER_WHEN_IDLING: f32 = 0.4;
    const SPEED_MULTIPLIER_WHEN_FIGHTING: f32 = 1.0;
    const LOOK_MAX_DIST: f32 = 8.0;
    const LOOK_MIN_INTERVAL: i32 = 30;
    const LOOK_MAX_INTERVAL: i32 = 60;
    const WALK_TO_LOOK_CLOSE_ENOUGH_DIST: i32 = 3;
    const CORE_LOOK_MIN_DURATION: i32 = 45;
    const CORE_LOOK_MAX_DURATION: i32 = 90;
    const DO_NOTHING_MIN_DURATION: i32 = 30;
    const DO_NOTHING_MAX_DURATION: i32 = 60;
    const OTHER_TARGET_MAX_EXTRA_DIST: f64 = 4.0;

    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        mob_entity.brain_attack_target_filter = Some(|_| true);

        let zoglin = Arc::new(Self {
            mob_entity,
            is_baby: AtomicBool::new(false),
            attack_animation_remaining_ticks: AtomicI32::new(0),
        });
        zoglin.mob_entity.with_brain(zoglin.as_ref(), |_| {});
        zoglin
    }

    #[must_use]
    pub fn is_baby(&self) -> bool {
        self.is_baby.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn is_adult(&self) -> bool {
        !self.is_baby()
    }

    /// Vanilla `Zoglin.setBaby`; growing up keeps the lowered attack damage, as in vanilla.
    pub fn set_baby(&self, baby: bool) {
        self.mob_entity
            .set_baby_flag(&self.is_baby, tracked_data::zoglin::DATA_BABY_ID, baby);
        if baby {
            self.mob_entity
                .living_entity
                .set_attribute_base(&Attributes::ATTACK_DAMAGE, Self::BABY_ATTACK_DAMAGE);
        }
    }

    #[must_use]
    pub fn get_attack_animation_remaining_ticks(&self) -> i32 {
        self.attack_animation_remaining_ticks
            .load(Ordering::Relaxed)
    }

    fn update_activity(&self) {
        let (entered_fight, has_attack_target) = self.mob_entity.with_brain(self, |brain| {
            let old_activity = brain.get_active_non_core_activity();
            brain.set_active_activity_to_first_valid(&ACTIVITY_PRIORITY);
            let new_activity = brain.get_active_non_core_activity();
            let entered_fight =
                new_activity == Some(Activity::Fight) && old_activity != Some(Activity::Fight);
            let has_attack_target = brain.has_memory_value(types::ATTACK_TARGET.id());
            (entered_fight, has_attack_target)
        });
        if entered_fight {
            self.make_sound(Sound::EntityZoglinAngry);
        }
        self.mob_entity.set_attacking(has_attack_target);
    }

    fn is_other_target_much_further_away(&self, attacker: &dyn EntityBase) -> bool {
        self.mob_entity.with_brain(self, |brain| {
            utils::is_other_target_much_further_away_than_current_attack_target(
                brain,
                self,
                attacker,
                Self::OTHER_TARGET_MAX_EXTRA_DIST,
            )
        })
    }

    fn set_attack_target(&self, attacker: &dyn EntityBase) {
        let world = self.get_entity().world.load_full();
        let Some(attacker_arc) = world.get_entity_by_uuid(attacker.get_entity().entity_uuid) else {
            return;
        };
        let attacker_id = attacker_arc.get_entity().entity_id;
        let previous_id = self
            .mob_entity
            .stored_target()
            .map(|target| target.get_entity().entity_id);
        let Ok(approved) = resolve_target_change(
            self,
            previous_id,
            Some(attacker_arc),
            TargetReason::TargetAttackedEntity,
        ) else {
            return;
        };
        let Some(target) = approved else {
            return;
        };
        let overridden = target.get_entity().entity_id != attacker_id;
        self.mob_entity.with_brain(self, |brain| {
            brain.erase(types::CANT_REACH_WALK_TARGET_SINCE.id());
            brain.attack_target_is_plugin_override = overridden;
            brain.set_with_expiry(
                types::ATTACK_TARGET,
                target,
                i64::from(Self::ATTACK_DURATION),
            );
        });
    }
}

fn get_activities(_mob: &dyn Mob) -> Vec<ActivityData> {
    vec![
        init_core_activity(),
        init_idle_activity(),
        init_fight_activity(),
    ]
}

fn init_core_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Core,
        0,
        vec![
            Box::new(Timed::new(LookAtTargetSink::new(
                ZoglinEntity::CORE_LOOK_MIN_DURATION,
                ZoglinEntity::CORE_LOOK_MAX_DURATION,
            ))),
            Box::new(Timed::new(MoveToTargetSink::default())),
        ],
    )
}

fn init_idle_activity() -> ActivityData {
    ActivityData::with_priority_start(
        Activity::Idle,
        10,
        vec![
            Box::new(start_attacking::create_with_reason(
                |_| true,
                find_nearest_valid_attack_target,
                target_reason,
            )),
            Box::new(set_entity_look_target_sometimes::create(
                ZoglinEntity::LOOK_MAX_DIST,
                ZoglinEntity::LOOK_MIN_INTERVAL,
                ZoglinEntity::LOOK_MAX_INTERVAL,
            )),
            Box::new(idle_movement_behaviors()),
        ],
    )
}

fn idle_movement_behaviors() -> impl BehaviorControl {
    run_one(vec![
        (
            Box::new(random_stroll::stroll(
                ZoglinEntity::SPEED_MULTIPLIER_WHEN_IDLING,
            )),
            2,
        ),
        (
            Box::new(set_walk_target_from_look_target::create(
                ZoglinEntity::SPEED_MULTIPLIER_WHEN_IDLING,
                ZoglinEntity::WALK_TO_LOOK_CLOSE_ENOUGH_DIST,
            )),
            2,
        ),
        (
            Box::new(DoNothing::new(
                ZoglinEntity::DO_NOTHING_MIN_DURATION,
                ZoglinEntity::DO_NOTHING_MAX_DURATION,
            )),
            1,
        ),
    ])
}

fn init_fight_activity() -> ActivityData {
    ActivityData::with_gate_memory(
        Activity::Fight,
        10,
        vec![
            Box::new(
                set_walk_target_from_attack_target_if_target_out_of_reach::create(|_| {
                    ZoglinEntity::SPEED_MULTIPLIER_WHEN_FIGHTING
                }),
            ),
            Box::new(melee_attack::create_with(
                is_adult_mob,
                ZoglinEntity::ATTACK_INTERVAL,
            )),
            Box::new(melee_attack::create_with(
                is_baby_mob,
                ZoglinEntity::BABY_ATTACK_INTERVAL,
            )),
            Box::new(stop_attacking_if_target_invalid::create_with_target_events(
                |_, _| false,
                |_, _| {},
            )),
        ],
        types::ATTACK_TARGET.id(),
    )
}

fn is_adult_mob(mob: &dyn Mob) -> bool {
    !mob.get_mob_entity().living_entity.is_baby()
}

fn is_baby_mob(mob: &dyn Mob) -> bool {
    mob.get_mob_entity().living_entity.is_baby()
}

fn target_reason(target: &dyn EntityBase) -> TargetReason {
    if target.get_player().is_some() {
        TargetReason::ClosestPlayer
    } else {
        TargetReason::ClosestEntity
    }
}

fn find_nearest_valid_attack_target(tick: &BrainTick<'_>) -> Option<Arc<dyn EntityBase>> {
    let visible = tick.state.get(types::NEAREST_VISIBLE_LIVING_ENTITIES)?;
    let ctx = tick.visibility();
    visible.find_closest(&ctx, |target| {
        let target_type = target.get_entity().entity_type;
        target_type != &EntityType::ZOGLIN
            && target_type != &EntityType::CREEPER
            && is_entity_attackable(&ctx, target.as_ref())
    })
}

impl Mob for ZoglinEntity {
    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        BRAIN_PROVIDER.make_brain(self, packed)
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.mob_entity.tick_brain(self);
        self.update_activity();
    }

    // Decrement before `server_ai_step` so an attack this tick keeps `ATTACK_ANIMATION_DURATION`.
    fn before_mob_ai_step(&self) {
        let _ = self.attack_animation_remaining_ticks.fetch_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            |ticks| (ticks > 0).then_some(ticks - 1),
        );
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        if target.get_living_entity().is_none() {
            return false;
        }
        let entity = self.get_entity();
        self.attack_animation_remaining_ticks
            .store(hoglin_base::ATTACK_ANIMATION_DURATION, Ordering::Relaxed);
        entity.world.load().send_entity_status(
            entity,
            EntityStatus::StartAttacking,
            ActorEventID::StartAttacking,
        );
        self.make_sound(Sound::EntityZoglinAttack);
        hoglin_base::hurt_and_throw_target(self, target)
    }

    fn blocked_by_item(&self, defender: &dyn EntityBase) {
        if !self.is_baby() {
            hoglin_base::throw_target(self, defender);
        }
    }

    fn on_damage_with_context(
        &self,
        _damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let Some(attacker) = cause.or(source) else {
            return true;
        };
        if attacker.get_living_entity().is_none() {
            return true;
        }
        if self.can_attack(attacker) && !self.is_other_target_much_further_away(attacker) {
            self.set_attack_target(attacker);
        }
        true
    }

    fn can_be_leashed(&self) -> bool {
        true
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        if self
            .mob_entity
            .brain_has_memory_value(types::ATTACK_TARGET.id())
        {
            Some(Sound::EntityZoglinAngry)
        } else {
            Some(Sound::EntityZoglinAmbient)
        }
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityZoglinStep, 0.15, 1.0);
    }

    fn get_base_experience_reward(&self) -> u32 {
        Self::XP_REWARD
    }

    fn mob_init_data_tracker(&self) {
        if self.is_baby() {
            self.get_entity()
                .set_synced_data(tracked_data::zoglin::DATA_BABY_ID, true);
        }
    }

    fn mob_metadata(&self) -> Option<MobMetadata> {
        let mut meta = MobMetadata::new();
        let mut any = false;

        let mob_flags = i8::from(self.mob_entity.is_no_ai())
            | (i8::from(self.mob_entity.is_left_handed()) << 1)
            | (i8::from(self.mob_entity.is_attacking()) << 2);
        if mob_flags != 0 {
            meta = meta.java_byte(tracked_data::zoglin::DATA_MOB_FLAGS_ID, mob_flags);
            if self.mob_entity.is_no_ai() {
                meta = meta.bedrock_no_ai(true);
            }
            any = true;
        }
        if self.is_baby() {
            meta = meta.baby_with(tracked_data::zoglin::DATA_BABY_ID, true);
            any = true;
        }

        any.then_some(meta)
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        if self.get_random().random::<f32>() < hoglin_base::PROBABILITY_OF_SPAWNING_AS_BABY {
            self.set_baby(true);
        }
        self.default_finalize_spawn(world, group_data)
    }

    fn spawn_as_baby(&self) -> bool {
        self.set_baby(true);
        true
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("IsBaby", self.is_baby());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_baby(nbt.get_bool("IsBaby").unwrap_or(false));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use pumpkin_data::attributes::Attributes;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::effect::StatusEffect;
    use pumpkin_data::entity::EntityType;
    use pumpkin_data::environment_attribute::Activity;
    use pumpkin_data::sound::Sound;
    use pumpkin_data::tag::Taggable;
    use pumpkin_data::tracked_data;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_protocol::java::client::play::Metadata;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_util::version::JavaMinecraftVersion;

    use super::*;
    use crate::entity::ageable::AgeableMob;
    use crate::entity::ai::brain::memory::NearestVisibleLivingEntities;
    use crate::entity::ai::test_support::{server, world, world_in_dimension};
    use crate::entity::default_passenger_attachment_point;
    use crate::entity::mob::hoglin::HoglinEntity;
    use crate::entity::passive::cow::CowEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn zoglin_at(world: &Arc<World>, pos: Vector3<f64>) -> Arc<ZoglinEntity> {
        ZoglinEntity::new(Entity::new(world.clone(), pos, &EntityType::ZOGLIN))
    }

    fn meta_bytes_for_bool(tracked: pumpkin_data::tracked_data::TrackedData, val: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        let _ = Metadata::new(tracked, val).write(&mut buf, &JavaMinecraftVersion::V_26_4);
        buf
    }

    #[tokio::test]
    async fn attributes_baby_damage_dimensions_metadata_and_traits_match_vanilla() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let zoglin = zoglin_at(&world, Vector3::new(0.5, 64.0, 0.5));
        let living = &zoglin.mob_entity.living_entity;
        let entity = &living.entity;

        assert!((living.get_attribute_value(&Attributes::MAX_HEALTH) - 40.0).abs() < 1.0e-6);
        assert!(
            (living.get_attribute_value(&Attributes::MOVEMENT_SPEED) - f64::from(0.3f32)).abs()
                < 1.0e-6
        );
        assert!(
            (living.get_attribute_value(&Attributes::KNOCKBACK_RESISTANCE) - f64::from(0.6f32))
                .abs()
                < 1.0e-6
        );
        assert!((living.get_attribute_value(&Attributes::ATTACK_KNOCKBACK) - 1.0).abs() < 1.0e-6);
        assert!((living.get_attribute_value(&Attributes::ATTACK_DAMAGE) - 6.0).abs() < 1.0e-6);
        assert!(entity.is_fire_immune());
        assert!(zoglin.can_be_leashed());
        assert!(zoglin.is_monster_class());
        assert_eq!(Mob::get_base_experience_reward(zoglin.as_ref()), 5);
        assert!(Mob::should_drop_loot(zoglin.as_ref()));
        assert!(Mob::should_drop_experience(zoglin.as_ref()));
        assert!(EntityType::ZOGLIN.has_tag(&pumpkin_data::tag::EntityType::MINECRAFT_ZOMBIES));
        assert!(EntityType::ZOGLIN.has_tag(&pumpkin_data::tag::EntityType::MINECRAFT_UNDEAD));
        assert!(
            world
                .get_loot_table(&format!(
                    "minecraft:entities/{}",
                    entity.entity_type.resource_name
                ))
                .is_some()
        );

        let adult_dims = entity.entity_dimension.load();
        assert!((adult_dims.width - 1.396_484_4).abs() < 1.0e-6);
        assert!((adult_dims.height - 1.4).abs() < 1.0e-6);
        assert!(zoglin.mob_metadata().is_none());

        zoglin.set_baby(true);
        assert!(zoglin.is_baby());
        assert!(!zoglin.is_adult());
        assert!((living.get_attribute_value(&Attributes::ATTACK_DAMAGE) - 0.5).abs() < 1.0e-6);
        // No baby movement speed modifier on Zoglin.
        assert!(
            (living.get_attribute_value(&Attributes::MOVEMENT_SPEED) - f64::from(0.3f32)).abs()
                < 1.0e-6
        );

        let baby_dims = entity.entity_dimension.load();
        assert!((baby_dims.width - 0.75).abs() < 1.0e-6);
        assert!((baby_dims.height - 0.85).abs() < 1.0e-6);
        assert!((baby_dims.eye_height - 0.625).abs() < 1.0e-6);
        let passenger_seat = default_passenger_attachment_point(zoglin.as_ref(), 0)
            .ok_or("Expected baby Zoglin passenger attachment")?;
        assert!((passenger_seat.y - 0.875).abs() < 1.0e-6);

        zoglin.mob_entity.set_attacking(true);
        let meta = zoglin
            .mob_metadata()
            .ok_or("Expected baby Zoglin metadata")?;
        let java = meta
            .to_java_spawn_metadata(JavaMinecraftVersion::V_26_4)
            .ok_or("Expected Java spawn metadata")?;
        let mut expected = Vec::new();
        let _ = Metadata::new(tracked_data::zoglin::DATA_MOB_FLAGS_ID, 4i8)
            .write(&mut expected, &JavaMinecraftVersion::V_26_4);
        expected.extend(meta_bytes_for_bool(
            tracked_data::zoglin::DATA_BABY_ID,
            true,
        ));
        expected.push(255);
        assert_eq!(&*java, expected.as_slice());

        // Growing up restores adult dimensions while keeping `ATTACK_DAMAGE` at 0.5 (vanilla).
        zoglin.set_baby(false);
        assert!(!zoglin.is_baby());
        assert!((living.get_attribute_value(&Attributes::ATTACK_DAMAGE) - 0.5).abs() < 1.0e-6);
        let regrown_dims = entity.entity_dimension.load();
        assert!((regrown_dims.width - 1.396_484_4).abs() < 1.0e-6);
        assert!((regrown_dims.height - 1.4).abs() < 1.0e-6);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn nbt_round_trip_preserves_baby_state_and_low_attack_damage() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);

        let baby = zoglin_at(&world, Vector3::new(0.5, 64.0, 0.5));
        baby.set_baby(true);
        let mut saved = NbtCompound::new();
        baby.mob_write_nbt(&mut saved);
        assert_eq!(saved.get_bool("IsBaby"), Some(true));

        let restored = zoglin_at(&world, Vector3::new(0.5, 64.0, 0.5));
        restored.mob_read_nbt(&saved);
        assert!(restored.is_baby());
        assert!(
            (restored
                .mob_entity
                .living_entity
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
                - 0.5)
                .abs()
                < 1.0e-6
        );
        assert!((restored.get_entity().entity_dimension.load().width - 0.75).abs() < 1.0e-6);

        let mut adult_nbt = NbtCompound::new();
        restored.set_baby(false);
        restored.mob_write_nbt(&mut adult_nbt);
        assert_eq!(adult_nbt.get_bool("IsBaby"), Some(false));

        let defaulted = zoglin_at(&world, Vector3::new(0.5, 64.0, 0.5));
        defaulted.set_baby(true);
        defaulted.mob_read_nbt(&NbtCompound::new());
        assert!(!defaulted.is_baby());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn brain_excludes_zoglins_and_creepers_and_prioritizes_fight_activity() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let zoglin = zoglin_at(&world, Vector3::new(0.0, 64.0, 0.0));
        assert!(world.spawn_entity(zoglin.clone()));

        let other_zoglin: Arc<dyn EntityBase> = zoglin_at(&world, Vector3::new(1.5, 64.0, 0.0));
        let creeper = crate::entity::r#type::from_type(
            &EntityType::CREEPER,
            Vector3::new(2.0, 64.0, 0.0),
            &world,
            uuid::Uuid::new_v4(),
        );
        let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(3.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(other_zoglin.clone()));
        assert!(world.spawn_entity(creeper.clone()));
        assert!(world.spawn_entity(cow.clone()));
        let cow_id = cow.get_entity().entity_id;

        assert_eq!(zoglin.get_ambient_sound(), Some(Sound::EntityZoglinAmbient));
        assert!(!zoglin.mob_entity.is_attacking());

        zoglin.mob_entity.with_brain(zoglin.as_ref(), |brain| {
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![other_zoglin, creeper, cow]),
            );
        });
        zoglin.custom_server_ai_step(zoglin.as_ref());

        assert_eq!(
            zoglin
                .mob_entity
                .get_target()
                .map(|t| t.get_entity().entity_id),
            Some(cow_id)
        );
        let active = zoglin.mob_entity.with_brain(zoglin.as_ref(), |brain| {
            (
                brain.is_active(Activity::Core),
                brain.is_active(Activity::Fight),
                brain.is_active(Activity::Idle),
            )
        });
        assert_eq!(active, (true, true, false));
        assert!(zoglin.mob_entity.is_attacking());
        assert_eq!(zoglin.get_ambient_sound(), Some(Sound::EntityZoglinAngry));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn adult_and_baby_melee_cooldowns_and_attack_animation_parity() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);

        let adult = zoglin_at(&world, Vector3::new(0.0, 64.0, 0.0));
        let adult_target: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.8, 64.0, 0.0),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(adult.clone()));
        assert!(world.spawn_entity(adult_target.clone()));

        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![adult_target.clone()]),
            );
            brain.set(types::ATTACK_TARGET, adult_target);
        });
        adult.update_activity();
        adult.custom_server_ai_step(adult.as_ref());
        let (has_cooldown, adult_cooldown) = adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            (
                brain.has_memory_value(types::ATTACK_COOLING_DOWN.id()),
                brain.time_until_expiry(types::ATTACK_COOLING_DOWN.id()),
            )
        });
        assert!(has_cooldown);
        assert_eq!(adult_cooldown, Some(40));
        assert_eq!(adult.get_attack_animation_remaining_ticks(), 10);
        adult.before_mob_ai_step();
        assert_eq!(adult.get_attack_animation_remaining_ticks(), 9);

        let baby = zoglin_at(&world, Vector3::new(20.0, 64.0, 0.0));
        baby.set_baby(true);
        let baby_target: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(20.6, 64.0, 0.0),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(baby.clone()));
        assert!(world.spawn_entity(baby_target.clone()));

        baby.mob_entity.with_brain(baby.as_ref(), |brain| {
            brain.set(
                types::NEAREST_VISIBLE_LIVING_ENTITIES,
                NearestVisibleLivingEntities::new(vec![baby_target.clone()]),
            );
            brain.set(types::ATTACK_TARGET, baby_target);
        });
        baby.update_activity();
        baby.custom_server_ai_step(baby.as_ref());
        let (has_baby_cooldown, baby_cooldown) =
            baby.mob_entity.with_brain(baby.as_ref(), |brain| {
                (
                    brain.has_memory_value(types::ATTACK_COOLING_DOWN.id()),
                    brain.time_until_expiry(types::ATTACK_COOLING_DOWN.id()),
                )
            });
        assert!(has_baby_cooldown);
        assert_eq!(baby_cooldown, Some(15));
        assert_eq!(baby.get_attack_animation_remaining_ticks(), 10);

        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn hurt_server_retaliates_within_four_block_threshold_with_expiry() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);

        let zoglin = zoglin_at(&world, Vector3::new(0.0, 64.0, 0.0));
        let current: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(2.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let too_far: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(7.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let close_enough: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(3.0, 64.0, 0.0),
            &EntityType::COW,
        ));
        let ghast = crate::entity::r#type::from_type(
            &EntityType::GHAST,
            Vector3::new(1.0, 64.0, 0.0),
            &world,
            uuid::Uuid::new_v4(),
        );
        for entity in [
            Arc::clone(&current),
            Arc::clone(&too_far),
            Arc::clone(&close_enough),
            Arc::clone(&ghast),
        ] {
            assert!(world.spawn_entity(entity));
        }
        assert!(world.spawn_entity(zoglin.clone()));

        zoglin.mob_entity.with_brain(zoglin.as_ref(), |brain| {
            brain.set(types::ATTACK_TARGET, current.clone());
            brain.set(types::CANT_REACH_WALK_TARGET_SINCE, 12i64);
        });

        // Current dist^2 = 4.0, far dist^2 = 49.0 > 4.0 + 16.0 => ignored.
        assert!(zoglin.on_damage_with_context(
            DamageType::MOB_ATTACK,
            Some(too_far.as_ref()),
            Some(too_far.as_ref()),
        ));
        assert_eq!(
            zoglin
                .mob_entity
                .get_target()
                .map(|t| t.get_entity().entity_id),
            Some(current.get_entity().entity_id)
        );

        // Ghast cannot be attacked => ignored even when closer than current target.
        assert!(zoglin.on_damage_with_context(
            DamageType::MOB_ATTACK,
            Some(ghast.as_ref()),
            Some(ghast.as_ref()),
        ));
        assert_eq!(
            zoglin
                .mob_entity
                .get_target()
                .map(|t| t.get_entity().entity_id),
            Some(current.get_entity().entity_id)
        );

        // New attacker dist^2 = 9.0 <= 4.0 + 16.0 => switches with 200-tick expiry & clears stuck timer.
        assert!(zoglin.on_damage_with_context(
            DamageType::MOB_ATTACK,
            Some(close_enough.as_ref()),
            Some(close_enough.as_ref()),
        ));
        let (target_id, expiry, has_cant_reach) =
            zoglin.mob_entity.with_brain(zoglin.as_ref(), |brain| {
                (
                    brain
                        .get(types::ATTACK_TARGET)
                        .map(|t| t.get_entity().entity_id),
                    brain.time_until_expiry(types::ATTACK_TARGET.id()),
                    brain.has_memory_value(types::CANT_REACH_WALK_TARGET_SINCE.id()),
                )
            });
        assert_eq!(target_id, Some(close_enough.get_entity().entity_id));
        assert_eq!(expiry, Some(200));
        assert!(!has_cant_reach);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn adult_and_baby_combat_damage_throw_and_shield_block_parity() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);

        let adult = zoglin_at(&world, Vector3::new(0.0, 64.0, 0.0));
        let arrow = crate::entity::r#type::from_type(
            &EntityType::ARROW,
            Vector3::new(1.0, 64.0, 0.0),
            &world,
            uuid::Uuid::new_v4(),
        );
        assert!(!adult.do_hurt_target(arrow.as_ref()));
        assert_eq!(adult.get_attack_animation_remaining_ticks(), 0);

        // Vanilla adult damage: attack / 2 + nextInt((int) attack) => [3.0, 8.0] for attack = 6.0.
        for _ in 0..10 {
            let prey = CowEntity::new(Entity::new(
                world.clone(),
                Vector3::new(1.5, 64.0, 0.0),
                &EntityType::COW,
            ));
            let initial_health = prey.mob_entity.living_entity.health.load();
            assert!(adult.do_hurt_target(prey.as_ref()));
            assert_eq!(adult.get_attack_animation_remaining_ticks(), 10);
            let damage_dealt = initial_health - prey.mob_entity.living_entity.health.load();
            assert!((3.0..=8.0).contains(&damage_dealt));

            let prey_entity = prey.get_entity();
            let vel = prey_entity.velocity.load();
            assert!(vel.y > 0.0);
            assert!(prey_entity.velocity_dirty.load(Ordering::SeqCst));
            assert!(prey_entity.sync_velocity.load(Ordering::SeqCst));
        }

        // High knockback resistance >= ATTACK_KNOCKBACK (1.0) suppresses throwTarget push.
        let resistant = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.0),
            &EntityType::COW,
        ));
        resistant
            .mob_entity
            .living_entity
            .set_attribute_base(&Attributes::KNOCKBACK_RESISTANCE, 1.0);
        hoglin_base::throw_target(adult.as_ref(), resistant.as_ref());
        assert_eq!(resistant.get_entity().velocity.load(), Vector3::default());

        // `blocked_by_item`: adults throw the defender, babies do not.
        let defender = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.0),
            &EntityType::COW,
        ));
        adult.blocked_by_item(defender.as_ref());
        assert!(defender.get_entity().velocity.load().y > 0.0);

        // Baby deals flat `0.5` damage and does not throw target (neither on hit nor shield block).
        let baby = zoglin_at(&world, Vector3::new(0.0, 64.0, 0.0));
        baby.set_baby(true);
        baby.mob_entity
            .living_entity
            .set_attribute_base(&Attributes::ATTACK_KNOCKBACK, 10.0);
        let baby_prey = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.0),
            &EntityType::COW,
        ));
        let pre_baby_health = baby_prey.mob_entity.living_entity.health.load();
        assert!(baby.do_hurt_target(baby_prey.as_ref()));
        assert!(
            ((pre_baby_health - baby_prey.mob_entity.living_entity.health.load()) - 0.5).abs()
                < 1.0e-5
        );
        // Even with boosted `ATTACK_KNOCKBACK`, `throwTarget` is skipped so vertical knockback stays `<= 0.4`.
        assert!(baby_prey.get_entity().velocity.load().y <= 0.4 + 1.0e-6);
        let baby_shield_defender = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 0.0),
            &EntityType::COW,
        ));
        baby.blocked_by_item(baby_shield_defender.as_ref());
        assert_eq!(
            baby_shield_defender.get_entity().velocity.load(),
            Vector3::default()
        );

        // Zoglins never zombify in the Overworld.
        for _ in 0..310 {
            adult.custom_server_ai_step(adult.as_ref());
        }
        assert!(!adult.get_entity().is_removed());

        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn hoglin_overworld_conversion_spawns_zoglin_with_nausea_and_baby_state() -> TestResult {
        let folder = tempfile::tempdir()?;
        let overworld = world_in_dimension(&folder, Dimension::OVERWORLD.clone());
        let hoglin = HoglinEntity::new(Entity::new(
            overworld.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::HOGLIN,
        ));
        hoglin.set_baby(true);
        hoglin
            .time_in_overworld
            .store(HoglinEntity::CONVERSION_TIME, Ordering::Relaxed);
        assert!(overworld.spawn_entity(hoglin.clone()));

        assert!(hoglin.is_converting(&overworld));
        hoglin.mob_tick(hoglin.as_ref());
        assert!(hoglin.get_entity().is_removed());

        let entities = overworld.entities.load();
        let converted = entities
            .iter()
            .find(|entity| entity.get_entity().entity_type == &EntityType::ZOGLIN)
            .ok_or("Expected Hoglin to convert into Zoglin")?;
        let zoglin = converted
            .cast_any()
            .downcast_ref::<ZoglinEntity>()
            .ok_or("Expected ZoglinEntity")?;
        assert!(zoglin.is_baby());
        assert!(
            (zoglin
                .mob_entity
                .living_entity
                .get_attribute_value(&Attributes::ATTACK_DAMAGE)
                - 0.5)
                .abs()
                < 1.0e-6
        );
        let (nausea_duration, nausea_amplifier) = {
            let effects = zoglin
                .mob_entity
                .living_entity
                .active_effects
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let nausea = effects
                .get(&StatusEffect::NAUSEA)
                .ok_or("Expected Nausea on converted Zoglin")?;
            (nausea.duration, nausea.amplifier)
        };
        assert_eq!(nausea_duration, 200);
        assert_eq!(nausea_amplifier, 0);

        overworld.level.shutdown().await;
        Ok(())
    }
}
