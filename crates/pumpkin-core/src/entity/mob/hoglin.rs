use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use pumpkin_data::attributes::Attributes;
use pumpkin_data::damage::DamageType;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::environment_attribute::EnvironmentAttribute;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::potion::Effect;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockState};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use crate::entity::ai::brain::memory::{PackedMemories, types};
use crate::entity::ai::brain::{Brain, BrainState};
use crate::entity::mob::abstract_piglin::NAUSEA_DURATION_TICKS;
use crate::entity::mob::conversion::{self, ConversionParams};
use crate::entity::mob::spawn::{SpawnGroupData, SpawnRuleLevel};
use crate::entity::mob::{hoglin_ai, hoglin_base};
use crate::entity::passive::animal::Animal;
use crate::entity::player::Player;
use crate::entity::{
    Entity, EntityBase,
    ageable::{AgeableData, AgeableMob},
    mob::{Mob, MobEntity},
};
use crate::world::World;

pub struct HoglinEntity {
    pub mob_entity: MobEntity,
    pub immune_to_zombification: AtomicBool,
    pub time_in_overworld: AtomicI32,
    pub cannot_be_hunted: AtomicBool,
    attack_animation: hoglin_base::AttackAnimation,
    pub ageable_data: AgeableData,
}

impl HoglinEntity {
    pub const CONVERSION_TIME: i32 = 300;
    pub const XP_REWARD: u32 = 5;
    pub const BABY_XP_REWARD: u32 = 3;
    const WALK_TARGET_VALUE_NEAR_REPELLENT: f32 = -1.0;
    const WALK_TARGET_VALUE_ON_CRIMSON_NYLIUM: f32 = 10.0;

    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        mob_entity.brain_attack_target_filter = Some(|_| true);
        {
            let mut attributes = mob_entity
                .living_entity
                .attributes
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(health) = attributes.get_mut(&Attributes::MAX_HEALTH.id) {
                health.base_value = 40.0;
                health.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(speed) = attributes.get_mut(&Attributes::MOVEMENT_SPEED.id) {
                speed.base_value = 0.3;
                speed.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(knockback_res) = attributes.get_mut(&Attributes::KNOCKBACK_RESISTANCE.id) {
                knockback_res.base_value = 0.6;
                knockback_res.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(attack_kb) = attributes.get_mut(&Attributes::ATTACK_KNOCKBACK.id) {
                attack_kb.base_value = 1.0;
                attack_kb.dirty.store(true, Ordering::Relaxed);
            }
            if let Some(damage) = attributes.get_mut(&Attributes::ATTACK_DAMAGE.id) {
                damage.base_value = 6.0;
                damage.dirty.store(true, Ordering::Relaxed);
            }
        }
        mob_entity.living_entity.health.store(40.0);

        let hoglin = Arc::new(Self {
            mob_entity,
            immune_to_zombification: AtomicBool::new(false),
            time_in_overworld: AtomicI32::new(0),
            cannot_be_hunted: AtomicBool::new(false),
            attack_animation: hoglin_base::AttackAnimation::default(),
            ageable_data: AgeableData::default(),
        });
        hoglin.mob_entity.with_brain(hoglin.as_ref(), |_| {});
        hoglin
    }

    #[must_use]
    pub fn get_attack_animation_remaining_ticks(&self) -> i32 {
        self.attack_animation.remaining_ticks()
    }

    pub fn is_immune_to_zombification(&self) -> bool {
        self.immune_to_zombification.load(Ordering::Relaxed)
    }

    pub fn set_immune_to_zombification(&self, immune: bool) {
        self.immune_to_zombification
            .store(immune, Ordering::Relaxed);
        self.mob_entity.living_entity.entity.set_synced_data(
            pumpkin_data::tracked_data::hoglin::DATA_IMMUNE_TO_ZOMBIFICATION,
            immune,
        );
    }

    pub fn is_converting(&self, world: &World) -> bool {
        !self.is_immune_to_zombification()
            && !self.mob_entity.is_no_ai()
            && world.environment_attributes().get_value_bool(
                EnvironmentAttribute::GameplayPiglinsZombify,
                &self.mob_entity.living_entity.entity.block_pos.load(),
            )
    }

    #[must_use]
    pub fn can_be_hunted(&self) -> bool {
        !self.is_baby() && !self.cannot_be_hunted.load(Ordering::Relaxed)
    }

    fn convert_to_zoglin(&self) {
        self.make_sound(Sound::EntityHoglinConvertedToZombified);
        conversion::convert_to(
            self,
            &EntityType::ZOGLIN,
            ConversionParams::single(true, false),
            |zoglin| {
                zoglin.get_mob_entity().living_entity.add_effect(Effect {
                    effect_type: &StatusEffect::NAUSEA,
                    duration: NAUSEA_DURATION_TICKS,
                    amplifier: 0,
                    ambient: false,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                });
            },
        );
    }
}

impl AgeableMob for HoglinEntity {
    fn get_ageable_data(&self) -> &AgeableData {
        &self.ageable_data
    }

    fn age_boundary_reached(&self) {
        let damage = if self.is_baby() { 0.5 } else { 6.0 };
        self.mob_entity
            .living_entity
            .set_attribute_base(&Attributes::ATTACK_DAMAGE, damage);
        // Apply the common growth dismount rule to address MC-188617.
        self.age_boundary_reached_super();
    }
}

impl Animal for HoglinEntity {
    fn is_food(&self, item_stack: &ItemStack) -> bool {
        item_stack.item.has_tag(&tag::Item::MINECRAFT_HOGLIN_FOOD)
    }

    fn get_breed_offspring(&self, _partner: &dyn EntityBase) -> Arc<dyn EntityBase> {
        let entity = self.get_entity();
        let offspring = Self::new(Entity::new(
            entity.world.load_full(),
            entity.pos.load(),
            &EntityType::HOGLIN,
        ));
        offspring.mob_entity.set_persistence_required();
        offspring
    }

    fn can_fall_in_love(&self) -> bool {
        !hoglin_ai::is_pacified(self) && !self.mob_entity.is_in_love()
    }
}

impl Mob for HoglinEntity {
    fn make_brain(&self, packed: &PackedMemories) -> Brain {
        hoglin_ai::BRAIN_PROVIDER.make_brain(self, packed)
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.mob_entity.tick_brain(self);
        hoglin_ai::update_activity(self);
        let world = self.get_entity().world.load();
        if self.is_converting(&world) {
            let time = self.time_in_overworld.fetch_add(1, Ordering::Relaxed) + 1;
            if time > Self::CONVERSION_TIME {
                self.convert_to_zoglin();
            }
        } else {
            self.time_in_overworld.store(0, Ordering::Relaxed);
        }
    }

    fn before_mob_ai_step(&self) {
        self.attack_animation.tick();
    }

    fn do_hurt_target(&self, target: &dyn EntityBase) -> bool {
        if target.get_living_entity().is_none() {
            return false;
        }
        self.attack_animation.start(self);
        self.make_sound(Sound::EntityHoglinAttack);
        hoglin_ai::on_hit_target(self, target);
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
        if let Some(attacker) = cause.or(source)
            && attacker.get_living_entity().is_some()
        {
            hoglin_ai::was_hurt_by(self, attacker);
        }
        true
    }

    fn can_be_leashed(&self) -> bool {
        true
    }

    fn remove_when_far_away(&self, _distance_sq: f64) -> bool {
        true
    }

    fn get_walk_target_value_in(&self, pos: &BlockPos, level: &dyn SpawnRuleLevel) -> f32 {
        self.get_walk_target_value_with_brain(pos, level, None)
    }

    fn get_walk_target_value_with_brain(
        &self,
        pos: &BlockPos,
        level: &dyn SpawnRuleLevel,
        brain: Option<&BrainState>,
    ) -> f32 {
        let repellent = brain.map_or_else(
            || self.mob_entity.brain_memory(types::NEAREST_REPELLENT),
            |state| state.get(types::NEAREST_REPELLENT).copied(),
        );
        if hoglin_ai::is_pos_near_nearest_repellent(repellent, pos) {
            Self::WALK_TARGET_VALUE_NEAR_REPELLENT
        } else if level.get_block(&pos.down()).id == Block::CRIMSON_NYLIUM.id {
            Self::WALK_TARGET_VALUE_ON_CRIMSON_NYLIUM
        } else {
            0.0
        }
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        let (handled, consumed) = self.animal_feed(player, item_stack).map_or_else(
            || {
                let consumed = self.ageable_interact(player, item_stack);
                (consumed, consumed)
            },
            |fed| (true, fed),
        );
        if consumed {
            self.mob_entity.set_persistence_required();
        }
        handled
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        hoglin_ai::get_sound_for_current_activity(self)
    }

    fn mob_play_step_sound(&self, _pos: &BlockPos, _state: &BlockState) {
        self.play_entity_sound(Sound::EntityHoglinStep, 0.15, 1.0);
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn as_ageable(&self) -> Option<&dyn AgeableMob> {
        Some(self)
    }

    fn as_animal(&self) -> Option<&dyn Animal> {
        Some(self)
    }

    fn as_hoglin(&self) -> Option<&HoglinEntity> {
        Some(self)
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        _reason: crate::entity::mob::spawn::EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        if hoglin_base::should_spawn_as_baby(world) {
            self.set_baby(true);
        }
        self.default_finalize_spawn(world, group_data)
    }

    fn should_drop_experience(&self) -> bool {
        true
    }

    fn get_base_experience_reward(&self) -> u32 {
        if self.is_baby() {
            Self::BABY_XP_REWARD
        } else {
            Self::XP_REWARD
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("IsImmuneToZombification", self.is_immune_to_zombification());
        nbt.put_int(
            "TimeInOverworld",
            self.time_in_overworld.load(Ordering::Relaxed),
        );
        nbt.put_bool(
            "CannotBeHunted",
            self.cannot_be_hunted.load(Ordering::Relaxed),
        );
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_immune_to_zombification(nbt.get_bool("IsImmuneToZombification").unwrap_or(false));
        self.time_in_overworld.store(
            nbt.get_int("TimeInOverworld").unwrap_or(0),
            Ordering::Relaxed,
        );
        self.cannot_be_hunted.store(
            nbt.get_bool("CannotBeHunted").unwrap_or(false),
            Ordering::Relaxed,
        );
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::math::vector3::Vector3;

    use futures::future::BoxFuture;
    use pumpkin_data::environment_attribute::Activity;
    use pumpkin_data::item::Item;

    use super::*;
    use crate::entity::ai::brain::sensing::DEFAULT_SCAN_RATE;
    use crate::entity::ai::test_support::{java_sound_recipient, server};
    use crate::entity::passive::cow::CowEntity;
    use crate::plugin::api::events::entity::entity_enter_love_mode::EntityEnterLoveModeEvent;
    use crate::plugin::api::events::entity::entity_target::{EntityTargetEvent, TargetReason};
    use crate::plugin::{EventPriority, EventRwHandler};
    use crate::server::Server;

    #[derive(Default)]
    struct CancelDrops {
        reasons: std::sync::Mutex<Vec<TargetReason>>,
        redirect_to: Option<i32>,
    }

    impl EventRwHandler<EntityTargetEvent> for CancelDrops {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityTargetEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.target_id.is_none() {
                    match self.redirect_to {
                        Some(id) => event.target_id = Some(id),
                        None => event.cancelled = true,
                    }
                    self.reasons
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(event.reason);
                }
            })
        }
    }

    struct CancelLove;

    impl EventRwHandler<EntityEnterLoveModeEvent> for CancelLove {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityEnterLoveModeEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                event.cancelled = true;
            })
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const ATTACK_TARGET_TTL: i64 = 200;

    fn hoglin_at(world: &Arc<World>, x: f64) -> Arc<HoglinEntity> {
        let hoglin = HoglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 0.0),
            &EntityType::HOGLIN,
        ));
        assert!(world.spawn_entity(hoglin.clone()));
        hoglin
    }

    fn spawn_cow(world: &Arc<World>, x: f64) -> Arc<dyn EntityBase> {
        let cow: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(x, 64.0, 0.0),
            &EntityType::COW,
        ));
        assert!(world.spawn_entity(cow.clone()));
        cow
    }

    fn hurt_by(hoglin: &HoglinEntity, attacker: &Arc<dyn EntityBase>) -> bool {
        hoglin.damage_with_context(
            hoglin,
            1.0,
            DamageType::MOB_ATTACK,
            None,
            Some(attacker.as_ref()),
            Some(attacker.as_ref()),
        )
    }

    fn attack_target_of(hoglin: &HoglinEntity) -> (Option<i32>, Option<i64>, bool) {
        hoglin.mob_entity.with_brain(hoglin, |brain| {
            (
                brain
                    .get(types::ATTACK_TARGET)
                    .map(|target| target.get_entity().entity_id),
                brain.time_until_expiry(types::ATTACK_TARGET.id()),
                brain.has_memory_value(types::PACIFIED.id()),
            )
        })
    }

    fn seed_world(world: &World, seed: u64) {
        *world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            pumpkin_util::random::legacy_rand::LegacyRand::from_seed(seed);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn later_hoglins_get_the_ageable_group_baby_roll() -> TestResult {
        use crate::entity::mob::spawn::EntitySpawnReason;

        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let first = hoglin_at(&world, 0.0);
        let second = hoglin_at(&world, 2.0);

        // Both Hoglin rolls miss, then AgeableMob rolls 0.033 for the second spawn.
        seed_world(&world, 2);
        let group = first.finalize_spawn(&world, EntitySpawnReason::Natural, None);
        second.finalize_spawn(&world, EntitySpawnReason::Natural, group);
        assert!(!first.is_baby());
        assert!(second.is_baby());
        assert_eq!(Mob::get_base_experience_reward(second.as_ref()), 3);
        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn outnumbered_attack_starts_animation_and_retreats_with_allies() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let adult = hoglin_at(&world, 0.0);
        let ally = hoglin_at(&world, 2.0);
        let piglin = crate::entity::mob::piglin::PiglinEntity::new(Entity::new(
            world.clone(),
            Vector3::new(1.0, 64.0, 0.0),
            &EntityType::PIGLIN,
        ));
        assert!(world.spawn_entity(piglin.clone()));
        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.set(types::ATTACK_TARGET, piglin.clone());
            brain.set(types::NEAREST_VISIBLE_ADULT_HOGLINS, vec![ally.clone()]);
            brain.set(types::VISIBLE_ADULT_HOGLIN_COUNT, 1);
            brain.set(types::VISIBLE_ADULT_PIGLIN_COUNT, 3);
        });

        assert!(adult.do_hurt_target(piglin.as_ref()));
        for body in [&adult, &ally] {
            assert!(body.mob_entity.get_target().is_none());
            assert!(
                body.mob_entity
                    .brain_memory(types::AVOID_TARGET)
                    .is_some_and(
                        |target| target.get_entity().entity_id == piglin.get_entity().entity_id
                    )
            );
        }
        for remaining in (1..=10).rev() {
            assert_eq!(adult.get_attack_animation_remaining_ticks(), remaining);
            adult.before_mob_ai_step();
        }
        adult.before_mob_ai_step();
        assert_eq!(adult.get_attack_animation_remaining_ticks(), 0);
        srv.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn shield_throw_uses_level_random_and_vanilla_rotation() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let adult = hoglin_at(&world, 0.0);
        let defender = spawn_cow(&world, 2.0);
        seed_world(&world, 42);
        adult.blocked_by_item(defender.as_ref());
        let velocity = defender.get_entity().velocity.load();
        srv.shutdown().await;

        // HoglinBase.throwTarget with seed 42 passes -2 directly to Vec3.yRot.
        assert!((velocity.x + 0.09460857).abs() < 1.0e-7);
        assert!((velocity.y - 0.34161171).abs() < 1.0e-7);
        assert!((velocity.z - 0.20671074).abs() < 1.0e-7);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hurt_adult_targets_attacker_and_rallies_visible_adults() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let adult = hoglin_at(&world, 0.0);
        let ally = hoglin_at(&world, 2.0);
        let attacker = spawn_cow(&world, 3.0);
        let attacker_id = attacker.get_entity().entity_id;
        let ally_base: Arc<dyn EntityBase> = ally.clone();
        adult.mob_entity.with_brain(adult.as_ref(), |brain| {
            brain.set(types::NEAREST_VISIBLE_ADULT_HOGLINS, vec![ally_base]);
            brain.set(types::PACIFIED, true);
        });

        assert!(hurt_by(&adult, &attacker));
        let adult_target = attack_target_of(&adult);
        let ally_target = attack_target_of(&ally);
        srv.shutdown().await;

        assert_eq!(adult_target, (Some(attacker_id), Some(200), false));
        assert_eq!(ally_target, (Some(attacker_id), Some(200), false));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hurt_baby_retreats_from_attacker() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let baby = hoglin_at(&world, 0.0);
        baby.set_baby(true);
        let attacker = spawn_cow(&world, 3.0);
        let attacker_id = attacker.get_entity().entity_id;

        assert!(hurt_by(&baby, &attacker));
        let target = attack_target_of(&baby).0;
        let (avoid, avoid_expiry) = baby.mob_entity.with_brain(baby.as_ref(), |brain| {
            (
                brain
                    .get(types::AVOID_TARGET)
                    .map(|target| target.get_entity().entity_id),
                brain.time_until_expiry(types::AVOID_TARGET.id()),
            )
        });
        srv.shutdown().await;

        assert_eq!(target, None);
        assert_eq!(avoid, Some(attacker_id));
        assert!(avoid_expiry.is_some_and(|ticks| (100..=400).contains(&ticks)));
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vetoed_retreat_keeps_the_attack_target() -> TestResult {
        for redirect in [false, true] {
            vetoed_retreat_keeps_target(redirect).await?;
        }
        Ok(())
    }

    async fn vetoed_retreat_keeps_target(redirect: bool) -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let baby = hoglin_at(&world, 0.0);
        baby.set_baby(true);
        let target = spawn_cow(&world, 2.0);
        let target_id = target.get_entity().entity_id;
        let attacker = spawn_cow(&world, 3.0);
        baby.mob_entity.with_brain(baby.as_ref(), |brain| {
            brain.set_with_expiry(types::ATTACK_TARGET, target.clone(), ATTACK_TARGET_TTL);
        });
        let listener = Arc::new(CancelDrops {
            redirect_to: redirect.then_some(target_id),
            ..CancelDrops::default()
        });
        srv.plugin_manager
            .register_blocking::<EntityTargetEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );

        assert!(hurt_by(&baby, &attacker));
        let (kept, expiry, _) = attack_target_of(&baby);
        let avoiding = baby.mob_entity.with_brain(baby.as_ref(), |brain| {
            brain.has_memory_value(types::AVOID_TARGET.id())
        });
        let reasons = listener
            .reasons
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        srv.shutdown().await;

        assert_eq!(kept, Some(target_id));
        assert_eq!(expiry, Some(ATTACK_TARGET_TTL));
        assert!(!avoiding);
        assert_eq!(reasons, vec![TargetReason::Fleeing]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn vetoed_breeding_drop_is_not_retried_every_tick() -> TestResult {
        for redirect in [false, true] {
            vetoed_breeding_drop_backs_off(redirect).await?;
        }
        Ok(())
    }

    async fn vetoed_breeding_drop_backs_off(redirect: bool) -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let hoglin = hoglin_at(&world, 0.0);
        let partner: Arc<dyn EntityBase> = hoglin_at(&world, 1.0);
        let target = spawn_cow(&world, 2.0);
        let target_id = target.get_entity().entity_id;
        hoglin.mob_entity.with_brain(hoglin.as_ref(), |brain| {
            brain.set(types::ATTACK_TARGET, target.clone());
            brain.set(types::BREED_TARGET, partner.clone());
            brain.set_active_activity_to_first_valid(&[Activity::Fight]);
        });
        let listener = Arc::new(CancelDrops {
            redirect_to: redirect.then_some(target_id),
            ..CancelDrops::default()
        });
        srv.plugin_manager
            .register_blocking::<EntityTargetEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );

        let events = || {
            listener
                .reasons
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        };
        for _ in 0..5 {
            hoglin.custom_server_ai_step(hoglin.as_ref());
        }
        let within_cooldown = events();
        world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age += i64::from(DEFAULT_SCAN_RATE);
        hoglin.custom_server_ai_step(hoglin.as_ref());
        let after_cooldown = events();
        let kept = attack_target_of(&hoglin).0;
        srv.shutdown().await;

        assert_eq!(kept, Some(target_id));
        assert_eq!(within_cooldown, vec![TargetReason::ForgotTarget]);
        assert_eq!(after_cooldown, vec![TargetReason::ForgotTarget; 2]);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_love_mode_keeps_the_food() -> TestResult {
        let folder = tempfile::tempdir()?;
        let srv = server(&folder).await?;
        let world = srv.get_world_from_dimension(&Dimension::OVERWORLD);
        let hoglin = hoglin_at(&world, 0.0);
        let (player, _peer) = java_sound_recipient(&srv, &world, "feeder")?;
        srv.plugin_manager
            .register_blocking::<EntityEnterLoveModeEvent, _>(
                Arc::new(CancelLove),
                EventPriority::Normal,
                None,
            );
        let mut food = ItemStack::new(2, &Item::CRIMSON_FUNGUS);

        let handled = hoglin.mob_interact(&player, &mut food);
        let persistent = hoglin
            .mob_entity
            .persistence_required
            .load(Ordering::Relaxed);
        let in_love = hoglin.mob_entity.is_in_love();
        srv.shutdown().await;

        assert!(handled);
        assert_eq!(food.item_count, 2);
        assert!(!persistent);
        assert!(!in_love);
        Ok(())
    }
}
