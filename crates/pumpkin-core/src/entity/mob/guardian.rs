use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::{Arc, Weak};

use pumpkin_data::entity::EntityType;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{damage::DamageType, sound::Sound, tracked_data};
use pumpkin_protocol::bedrock::client::set_actor_data::{
    MetadataValue, SyncedActorDataList, entity_data_key,
};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::control::guardian_move_control::GuardianMoveControl;
use crate::entity::ai::pathfinder::{Navigator, node::PathType};
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::breath::MAX_AIR;
use crate::entity::custom_sound::CustomSound;
use crate::entity::living::LivingEntity;
use crate::entity::mob::elder_guardian;
use crate::entity::mob::spawn::SpawnRuleLevel;
use crate::entity::passive::abstract_fish::{SINK_SPEED, WATER_FRICTION};
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls,
        guardian_attack::{GuardianAttackGoal, MIN_TARGET_DISTANCE_SQ},
        look_around::RandomLookAroundGoal,
        look_at_entity::LookAtEntityGoal,
        move_towards_restriction::MoveTowardsRestrictionGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{Mob, MobEntity},
};
use crate::world::World;

const STROLL_INTERVAL: i32 = 80;
const ELDER_STROLL_INTERVAL: i32 = 400;
const AMBIENT_SOUND_INTERVAL: i32 = 160;
const MAX_HEAD_X_ROT: f32 = 180.0;
const WATER_ACCELERATION: f32 = 0.1;
const FLOP_HORIZONTAL: f32 = 0.4;
const FLOP_VERTICAL: f64 = 0.5;
const THORNS_DAMAGE: f32 = 2.0;

const GUARDIAN_PREY: TargetMatch = TargetMatch::AnyOf(&[
    &EntityType::PLAYER,
    &EntityType::SQUID,
    &EntityType::GLOW_SQUID,
    &EntityType::AXOLOTL,
]);

/// Vanilla `GuardianAttackSelector`: nothing within 3 blocks.
fn outside_melee_range(hunter: &dyn Mob, target: &LivingEntity, _world: &World) -> bool {
    let hunter_pos = hunter.get_mob_entity().living_entity.entity.pos.load();
    target
        .entity
        .pos
        .load()
        .squared_distance_to_vec(&hunter_pos)
        > MIN_TARGET_DISTANCE_SQ
}

const GUARDIAN_HUNTS: &[Hunt] = &[Hunt::new(1, GUARDIAN_PREY, true).matching(outside_melee_range)];

/// What the goals and the move control share with the guardian.
#[derive(Default)]
pub struct GuardianState {
    moving: AtomicBool,
    attack_target: AtomicI32,
    /// Vanilla `randomStrollGoal.trigger()`.
    pub stroll_trigger: Arc<AtomicBool>,
}

impl GuardianState {
    pub fn set_moving(&self, entity: &Entity, moving: bool) {
        if self.moving.swap(moving, Relaxed) != moving {
            entity.set_synced_data(tracked_data::guardian::DATA_ID_MOVING, moving);
        }
    }

    pub fn attack_target_id(&self) -> i32 {
        self.attack_target.load(Relaxed)
    }

    pub fn has_active_attack_target(&self) -> bool {
        self.attack_target_id() != 0
    }

    /// `0` clears the beam.
    pub fn set_attack_target(&self, entity: &Entity, target_id: i32) {
        if self.attack_target.swap(target_id, Relaxed) != target_id {
            entity.set_synced_data(
                tracked_data::guardian::DATA_ID_ATTACK_TARGET,
                VarInt(target_id),
            );
            let mut bedrock_meta = SyncedActorDataList::new();
            bedrock_meta.set(
                entity_data_key::TARGET,
                MetadataValue::Int64(if target_id == 0 {
                    -1
                } else {
                    i64::from(target_id)
                }),
            );
            entity.send_bedrock_actor_data(&bedrock_meta);
        }
    }
}

/// Vanilla `Guardian`, and `ElderGuardian` by entity type.
pub struct GuardianEntity {
    pub mob_entity: MobEntity,
    state: Arc<GuardianState>,
}

impl GuardianEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let is_elder = entity.entity_type == &EntityType::ELDER_GUARDIAN;
        let mut mob_entity = MobEntity::new(entity);
        let state = Arc::new(GuardianState::default());

        let navigator = mob_entity
            .navigator
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *navigator = Navigator::water_bound(false);
        navigator.set_pathfinding_malus(PathType::Water, 0.0);
        *mob_entity
            .move_control
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Box::new(GuardianMoveControl::new(state.clone()));
        if is_elder {
            mob_entity.set_persistence_required();
        }

        let mob_arc = Arc::new(Self { mob_entity, state });
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            let move_and_look = Controls::MOVE | Controls::LOOK;
            let stroll_interval = if is_elder {
                ELDER_STROLL_INTERVAL
            } else {
                STROLL_INTERVAL
            };

            goal_selector.add_goal(
                4,
                Box::new(GuardianAttackGoal::new(mob_arc.state.clone(), is_elder)),
            );
            goal_selector.add_goal(
                5,
                Box::new(MoveTowardsRestrictionGoal::new(1.0).with_controls(move_and_look)),
            );
            goal_selector.add_goal(
                7,
                Box::new(
                    WanderAroundGoal::with_interval(1.0, stroll_interval)
                        .with_controls(move_and_look)
                        .with_trigger(mob_arc.state.stroll_trigger.clone()),
                ),
            );
            goal_selector.add_goal(
                8,
                LookAtEntityGoal::with_default(mob_weak.clone(), &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(
                8,
                Box::new(LookAtEntityGoal::matching(
                    mob_weak,
                    TargetMatch::GUARDIAN_LIKE,
                    12.0,
                    0.01,
                    false,
                )),
            );
            goal_selector.add_goal(9, Box::new(RandomLookAroundGoal::default()));

            let target_selector = &mob_arc.mob_entity.target_selector;
            hunting::apply(target_selector, &mob_arc.mob_entity, GUARDIAN_HUNTS);
        };

        mob_arc
    }

    fn is_elder(&self) -> bool {
        self.get_entity().entity_type == &EntityType::ELDER_GUARDIAN
    }
}

impl CustomSound for GuardianEntity {
    fn hurt_sound(&self) -> Option<Sound> {
        let in_water = self.get_entity().is_in_water();
        Some(match (self.is_elder(), in_water) {
            (false, true) => Sound::EntityGuardianHurt,
            (false, false) => Sound::EntityGuardianHurtLand,
            (true, true) => Sound::EntityElderGuardianHurt,
            (true, false) => Sound::EntityElderGuardianHurtLand,
        })
    }

    fn death_sound(&self) -> Option<Sound> {
        let in_water = self.get_entity().is_in_water();
        Some(match (self.is_elder(), in_water) {
            (false, true) => Sound::EntityGuardianDeath,
            (false, false) => Sound::EntityGuardianDeathLand,
            (true, true) => Sound::EntityElderGuardianDeath,
            (true, false) => Sound::EntityElderGuardianDeathLand,
        })
    }
}

fn guardian_walk_target_value(
    level: &dyn SpawnRuleLevel,
    pos: &pumpkin_util::math::position::BlockPos,
) -> f32 {
    if level.get_fluid(pos).has_tag(&tag::Fluid::MINECRAFT_WATER) {
        10.0 + level.get_pathfinding_cost_from_light_levels(pos)
    } else {
        crate::entity::mob::monster_walk_target_value(level, pos)
    }
}

impl Mob for GuardianEntity {
    fn get_walk_target_value_in(
        &self,
        pos: &pumpkin_util::math::position::BlockPos,
        level: &dyn SpawnRuleLevel,
    ) -> f32 {
        guardian_walk_target_value(level, pos)
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        // A plugin can redirect a target drop straight to another living entity.
        let locked = self.state.attack_target.load(Relaxed);
        if locked != 0
            && target
                .as_ref()
                .is_some_and(|next| next.get_entity().entity_id != locked)
            && self.mob_entity.stored_target().is_some()
        {
            self.state.set_attack_target(self.get_entity(), 0);
        }
        self.mob_entity.set_target(target);
    }

    fn mob_bedrock_spawn_metadata(&self) -> Option<SyncedActorDataList> {
        let mut data = self.mob_metadata().map(|meta| meta.to_bedrock_actor_data());
        let target_id = self.state.attack_target_id();
        if target_id != 0 {
            data.get_or_insert_with(SyncedActorDataList::new).set(
                entity_data_key::TARGET,
                MetadataValue::Int64(i64::from(target_id)),
            );
        }
        data
    }

    fn check_spawn_obstruction(&self, level: &dyn SpawnRuleLevel) -> bool {
        level.world().is_unobstructed(self.get_entity())
    }

    fn as_custom_sound(&self) -> Option<&dyn CustomSound> {
        Some(self)
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        let in_water = self.get_entity().is_in_water();
        Some(match (self.is_elder(), in_water) {
            (false, true) => Sound::EntityGuardianAmbient,
            (false, false) => Sound::EntityGuardianAmbientLand,
            (true, true) => Sound::EntityElderGuardianAmbient,
            (true, false) => Sound::EntityElderGuardianAmbientLand,
        })
    }

    fn get_ambient_sound_interval(&self) -> i32 {
        AMBIENT_SOUND_INTERVAL
    }

    fn get_max_look_pitch_change(&self) -> f32 {
        MAX_HEAD_X_ROT
    }

    fn player_tick_range(&self) -> f64 {
        // The elder's curse changes players this far away.
        if self.is_elder() {
            elder_guardian::EFFECT_RADIUS
        } else {
            0.0
        }
    }

    /// The server side of vanilla `Guardian.aiStep`.
    fn before_mob_ai_step(&self) {
        let entity = self.get_entity();
        if !self.mob_entity.living_entity.is_alive() {
            return;
        }
        if entity.is_in_water() {
            entity.set_air_supply(MAX_AIR);
        } else if entity.on_ground.load(Relaxed) {
            let mut rng = self.get_random();
            let hop = Vector3::new(
                f64::from((rng.random::<f32>() * 2.0 - 1.0) * FLOP_HORIZONTAL),
                FLOP_VERTICAL,
                f64::from((rng.random::<f32>() * 2.0 - 1.0) * FLOP_HORIZONTAL),
            );
            entity.velocity.store(entity.velocity.load() + hop);
            entity.yaw.store(rng.random::<f32>() * 360.0);
            entity.on_ground.store(false, Relaxed);
            entity.velocity_dirty.store(true, Relaxed);
        }
        if self.state.has_active_attack_target() {
            entity.yaw.store(entity.head_yaw.load());
        }
    }

    fn travel_in_water(&self, caller: &dyn EntityBase, _gravity: f64, _falling: bool) {
        let living = &self.mob_entity.living_entity;
        let entity = &living.entity;
        entity.update_velocity_from_input(
            living.movement_input.load(),
            f64::from(WATER_ACCELERATION),
        );
        living.make_move(caller);
        let mut velocity = entity.velocity.load() * WATER_FRICTION;
        if !self.state.moving.load(Relaxed) && self.mob_entity.get_target().is_none() {
            velocity.y -= SINK_SPEED;
        }
        entity.velocity.store(velocity);
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        if self.is_elder() {
            elder_guardian::custom_server_ai_step(self);
        }
    }

    /// The thorns part of vanilla `Guardian.hurtServer`, which runs before the damage is applied.
    fn on_damage_attempt_with_context(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        _cause: Option<&dyn EntityBase>,
    ) {
        if !self.state.moving.load(Relaxed)
            && !damage_type.has_tag(&tag::DamageType::MINECRAFT_AVOIDS_GUARDIAN_THORNS)
            && damage_type != DamageType::THORNS
            && let Some(attacker) = source
            && attacker.get_living_entity().is_some()
        {
            let guardian: &dyn EntityBase = self;
            attacker.damage_with_context(
                attacker,
                THORNS_DAMAGE,
                DamageType::THORNS,
                None,
                Some(guardian),
                Some(guardian),
            );
        }
        self.state.stroll_trigger.store(true, Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use crate::plugin::api::events::entity::AttributeCause;
    use std::sync::{Arc, atomic::Ordering::Relaxed};

    use pumpkin_data::{
        Block, Enchantment, attributes::Attributes, data_component_impl::EquipmentSlot,
        dimension::Dimension, effect::StatusEffect, entity::EntityType, item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_util::{
        Difficulty,
        math::{position::BlockPos, vector3::Vector3},
    };
    use pumpkin_world::chunk::{ChunkData, format::LightContainer};

    use super::{GuardianEntity, SpawnRuleLevel};
    use crate::entity::{Entity, EntityBase, ai::test_support, living::LivingEntity, mob::Mob};

    #[tokio::test]
    async fn guardian_sky_check_looks_through_water_but_not_kelp()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let pos = BlockPos::new(4, world.sea_level - 3, 4);
        let chunk = ChunkData::empty_sync(0, 0);
        chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sky_light = (0..chunk.section.count)
            .map(|_| LightContainer::new_empty(0))
            .collect();
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk.clone());
        for y in pos.0.y..world.sea_level {
            chunk.set_block_absolute_y(4, y, 4, Block::WATER.default_state.id);
        }
        world.set_sky_light_level(
            &BlockPos::new(4, world.sea_level, 4),
            crate::world::MAX_LIGHT_LEVEL,
        );
        assert!(!world.can_see_sky(&pos));
        assert!(world.can_see_sky_from_below_water(&pos));
        chunk.set_block_absolute_y(4, pos.0.y + 1, 4, Block::KELP.default_state.id);
        assert!(!world.can_see_sky_from_below_water(&pos));
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn guardian_beam_locks_and_deals_damage_on_schedule()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_difficulty(Difficulty::Hard);
        for (kind, hit_tick, impaling, damage) in [
            (&EntityType::GUARDIAN, 90, false, 3.0),
            (&EntityType::GUARDIAN, 90, true, 16.5),
            (&EntityType::ELDER_GUARDIAN, 70, false, 5.0),
        ] {
            let guardian = GuardianEntity::new(Entity::new(
                world.clone(),
                Vector3::new(2.5, 64.0, 4.5),
                kind,
            ));
            let squid = Arc::new(LivingEntity::new(Entity::new(
                world.clone(),
                Vector3::new(8.5, 64.0, 4.5),
                &EntityType::SQUID,
            )));
            squid.set_max_health(20.0, AttributeCause::Unknown);
            squid.set_health(20.0);
            let full = squid.health.load();
            if impaling {
                let mut trident = ItemStack::new(1, &Item::TRIDENT);
                trident.add_enchantment(&Enchantment::IMPALING, 1);
                guardian
                    .mob_entity
                    .set_item_slot(&EquipmentSlot::MAIN_HAND, trident);
            } else {
                // Isolate the magic hit, normally masked by the stronger melee hit.
                guardian.mob_entity.living_entity.set_attribute_base(
                    &Attributes::ATTACK_DAMAGE,
                    0.0,
                    AttributeCause::Unknown,
                );
            }
            guardian.mob_entity.set_target(Some(squid.clone()));
            let entity = guardian.get_entity();
            for tick in 1..=hit_tick {
                entity.tick_count.store(tick, Relaxed);
                guardian
                    .mob_entity
                    .server_ai_step(guardian.as_ref(), guardian.as_ref());
                if tick == 9 {
                    assert_eq!(guardian.state.attack_target.load(Relaxed), 0);
                } else if tick == 10 {
                    assert_eq!(
                        guardian.state.attack_target.load(Relaxed),
                        squid.entity.entity_id
                    );
                }
                if tick < hit_tick {
                    assert_eq!(squid.health.load(), full);
                }
            }
            assert_eq!(squid.health.load(), full - damage);
            assert!(guardian.mob_entity.get_target().is_none());
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn elder_guardian_curse_excludes_the_radius_boundary()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Diver")?;
        let pos = Vector3::new(0.0, 64.0, 0.0);
        let elder = GuardianEntity::new(Entity::new(world, pos, &EntityType::ELDER_GUARDIAN));
        let entity = elder.get_entity();
        let tick = 1200 - entity.entity_id.rem_euclid(1200);
        player.get_entity().set_pos(pos.add_raw(50.0, 0.0, 0.0));
        entity.tick_count.store(tick, Relaxed);
        elder.custom_server_ai_step(elder.as_ref());
        assert!(player.get_effect(&StatusEffect::MINING_FATIGUE).is_none());
        player.get_entity().set_pos(pos.add_raw(49.0, 0.0, 0.0));
        entity.tick_count.store(tick + 1200, Relaxed);
        elder.custom_server_ai_step(elder.as_ref());
        let fatigue = player
            .get_effect(&StatusEffect::MINING_FATIGUE)
            .ok_or("missing elder curse")?;
        assert_eq!((fatigue.amplifier, fatigue.duration), (2, 6000));
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn guardian_beam_recharges_when_target_changes_mid_charge()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let guardian = GuardianEntity::new(Entity::new(
            world.clone(),
            Vector3::new(2.5, 64.0, 4.5),
            &EntityType::GUARDIAN,
        ));
        let first = Arc::new(LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 4.5),
            &EntityType::SQUID,
        )));
        let second = Arc::new(LivingEntity::new(Entity::new(
            world.clone(),
            Vector3::new(8.5, 64.0, 6.5),
            &EntityType::SQUID,
        )));
        let second_full = second.health.load();
        guardian.mob_entity.set_target(Some(first.clone()));
        let entity = guardian.get_entity();
        for tick in 1..=89 {
            entity.tick_count.store(tick, Relaxed);
            guardian
                .mob_entity
                .server_ai_step(guardian.as_ref(), guardian.as_ref());
        }
        assert_eq!(guardian.state.attack_target_id(), first.entity.entity_id);

        // Replace target directly (as clear+reacquire or WASM set_target does).
        guardian.mob_entity.set_target(Some(second.clone()));
        entity.tick_count.store(90, Relaxed);
        guardian
            .mob_entity
            .server_ai_step(guardian.as_ref(), guardian.as_ref());
        assert_eq!(guardian.state.attack_target_id(), 0);
        assert_eq!(second.health.load(), second_full);

        for tick in 91..=99 {
            entity.tick_count.store(tick, Relaxed);
            guardian
                .mob_entity
                .server_ai_step(guardian.as_ref(), guardian.as_ref());
        }
        assert_eq!(guardian.state.attack_target_id(), second.entity.entity_id);
        assert_eq!(second.health.load(), second_full);

        server.shutdown().await;
        Ok(())
    }
}
