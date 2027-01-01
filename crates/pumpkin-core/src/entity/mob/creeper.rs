use std::sync::{
    Arc, Weak,
    atomic::{AtomicBool, AtomicI32, Ordering},
};

use crate::entity::area_effect_cloud::AreaEffectCloudEntity;
use crate::plugin::api::events::entity::CreeperPowerEvent;
use crate::world::loot::{LootContextParameters, generate_loot_from_handle};
use pumpkin_data::damage::DamageType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{
    entity::EntityType,
    item::Item,
    sound::{Sound, SoundCategory},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::Hand;
use rand::RngExt;

use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::{
    Entity, EntityBase,
    ai::behavior::fleeing::{self, Flee},
    ai::goal::{
        creeper_ignite::CreeperIgniteGoal, look_around::RandomLookAroundGoal,
        look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, revenge::RevengeGoal,
        swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    ai::target_match::TargetMatch,
    living::LivingEntity,
    mob::{Mob, MobEntity},
    player::Player,
};

const DEFAULT_FUSE_TIME: i32 = 30;
const DEFAULT_EXPLOSION_RADIUS: i32 = 3;

const CREEPER_FLEES: &[Flee] = &[
    Flee::new(3, TargetMatch::Type(&EntityType::OCELOT), 6.0, 1.0, 1.2),
    Flee::new(3, TargetMatch::Type(&EntityType::CAT), 6.0, 1.0, 1.2),
];

const CREEPER_HUNTS: &[Hunt] = &[Hunt::new(1, TargetMatch::Type(&EntityType::PLAYER), true)];

pub struct CreeperEntity {
    pub mob_entity: MobEntity,
    pub fuse_speed: AtomicI32,
    pub current_fuse_time: AtomicI32,
    pub last_fuse_time: AtomicI32,
    pub fuse_time: AtomicI32,
    pub explosion_radius: AtomicI32,
    pub ignited: AtomicBool,
    pub charged: AtomicBool,
    dropped_skulls: AtomicBool,
}

impl CreeperEntity {
    pub fn new(entity: Entity) -> Arc<Self> {
        let mut mob_entity = MobEntity::new(entity);
        let navigator = mob_entity
            .navigator
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        navigator.set_can_float(true);
        navigator.set_on_pathfinding_start(Some(|living, nav| {
            let target = living
                .entity
                .world
                .load()
                .get_entity_by_id(living.entity.entity_id)
                .and_then(|entity| entity.get_mob()?.get_mob_entity().get_target());
            nav.allowed_fall_damage = if target.is_some() {
                living.health.load() - 1.0
            } else {
                0.0
            };
        }));

        let entity = Self {
            mob_entity,
            fuse_speed: AtomicI32::new(-1),
            current_fuse_time: AtomicI32::new(0),
            last_fuse_time: AtomicI32::new(0),
            fuse_time: AtomicI32::new(DEFAULT_FUSE_TIME),
            explosion_radius: AtomicI32::new(DEFAULT_EXPLOSION_RADIUS),
            ignited: AtomicBool::new(false),
            charged: AtomicBool::new(false),
            dropped_skulls: AtomicBool::new(false),
        };
        let mob_arc = Arc::new(entity);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            let target_selector = &mob_arc.mob_entity.target_selector;

            goal_selector.add_goal(1, Box::new(SwimGoal::default()));
            goal_selector.add_goal(
                2,
                Box::new(CreeperIgniteGoal::new(Arc::downgrade(&mob_arc))),
            );
            fleeing::apply(goal_selector, CREEPER_FLEES);
            goal_selector.add_goal(4, Box::new(MeleeAttackGoal::new(1.0, false)));
            goal_selector.add_goal(5, Box::new(WanderAroundGoal::water_avoiding(0.8)));

            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(6, Box::new(RandomLookAroundGoal::default()));

            hunting::apply(target_selector, &mob_arc.mob_entity, CREEPER_HUNTS);
            target_selector.add_goal(2, Box::new(RevengeGoal::new(true)));
        };

        mob_arc
    }

    pub fn set_fuse_speed(&self, speed: i32) {
        self.fuse_speed.store(speed, Ordering::Relaxed);
        self.mob_entity
            .living_entity
            .entity
            .set_synced_data(pumpkin_data::tracked_data::creeper::FUSE_ID, VarInt(speed));
    }

    fn spawn_lingering_cloud(&self) {
        let living = &self.mob_entity.living_entity;
        let effects: Vec<_> = living
            .active_effects
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .map(|e| {
                (
                    e.effect_type,
                    e.duration,
                    e.amplifier,
                    e.ambient,
                    e.show_particles,
                    e.show_icon,
                )
            })
            .collect();
        if effects.is_empty() {
            return;
        }
        let world = living.entity.world.load_full();
        let cloud = Entity::new(
            world.clone(),
            living.entity.pos.load(),
            &EntityType::AREA_EFFECT_CLOUD,
        );
        world.spawn_entity(AreaEffectCloudEntity::create(
            cloud,
            ItemStack::EMPTY.clone(),
            effects,
            300,
            2.5,
            20,
            10,
            -0.5,
            0,
        ));
    }

    pub fn explode(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        let radius = self.explosion_radius.load(Ordering::Relaxed) as f32;
        let multiplier = if self.charged.load(Ordering::Relaxed) {
            2.0
        } else {
            1.0
        };
        self.mob_entity
            .living_entity
            .dead
            .store(true, Ordering::Relaxed);
        let world = entity.world.load();
        let pos = entity.pos.load();
        world.explode_from(
            self,
            pos,
            radius * multiplier,
            crate::world::ExplosionInteraction::Mob,
        );
        self.spawn_lingering_cloud();
        self.mob_entity
            .living_entity
            .trigger_on_death_mob_effects(DamageType::PLAYER_EXPLOSION);
        entity.remove();
    }
}

impl Mob for CreeperEntity {
    fn cause_fall_damage(
        &self,
        caller: &dyn EntityBase,
        fall_distance: f64,
        damage_modifier: f32,
        damage_type: DamageType,
    ) -> bool {
        let damaged = self.mob_entity.living_entity.cause_fall_damage(
            caller,
            fall_distance,
            damage_modifier,
            damage_type,
        );
        let max_swell = self.fuse_time.load(Ordering::Relaxed) - 5;
        let swell = self
            .current_fuse_time
            .load(Ordering::Relaxed)
            .wrapping_add((fall_distance * 1.5) as i32);
        self.current_fuse_time
            .store(swell.min(max_swell), Ordering::Relaxed);
        damaged
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_bool("powered", self.charged.load(Ordering::Relaxed));
        nbt.put_short("Fuse", self.fuse_time.load(Ordering::Relaxed) as i16);
        nbt.put_byte(
            "ExplosionRadius",
            self.explosion_radius.load(Ordering::Relaxed) as i8,
        );
        nbt.put_bool("ignited", self.ignited.load(Ordering::Relaxed));
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_charged(nbt.get_bool("powered").unwrap_or(false));
        self.set_fuse(nbt.get_short("Fuse").map_or(DEFAULT_FUSE_TIME, i32::from));
        self.set_explosion_radius(
            nbt.get_byte("ExplosionRadius")
                .map_or(DEFAULT_EXPLOSION_RADIUS, i32::from),
        );
        if nbt.get_bool("ignited").unwrap_or(false) {
            self.set_ignited(true);
        }
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_metadata(&self) -> Option<crate::entity::mob::MobMetadata> {
        let mut meta = crate::entity::mob::MobMetadata::new();
        if self.is_charged() {
            meta = meta.charged(true);
        }
        if self.is_ignited() {
            meta = meta.ignited(true);
        }
        let fuse = self.fuse_speed.load(Ordering::Relaxed);
        if fuse != -1 {
            meta = meta.fuse_speed(fuse);
        }
        Some(meta)
    }

    fn mob_on_lightning_strike(
        &self,
        caller: &dyn EntityBase,
        lightning: &crate::entity::lightning::LightningBoltEntity,
    ) {
        self.mob_entity
            .living_entity
            .on_lightning_strike(caller, lightning);
        if let Some(server) = self.get_entity().world.load().server.upgrade()
            && server.plugin_manager.has_handlers::<CreeperPowerEvent>()
        {
            let event = CreeperPowerEvent::new(
                self.get_entity().entity_id,
                Some(lightning.get_entity().entity_id),
                "lightning".into(),
            );
            if server
                .plugin_manager
                .fire_blocking(&server, event)
                .cancelled
            {
                return;
            }
        }
        self.set_charged(true);
    }

    fn has_audited_tick(&self) -> bool {
        // Conservatively fall back whenever the creeper is priming, ignited, or has a short fuse
        // that fall damage could push close to detonation or emit `GameEvent::PrimeFuse`.
        !self.ignited.load(Ordering::Relaxed)
            && self.fuse_speed.load(Ordering::Relaxed) <= 0
            && self.current_fuse_time.load(Ordering::Relaxed) == 0
            && self.fuse_time.load(Ordering::Relaxed) > 5
    }

    fn has_global_tick_reach(&self) -> bool {
        // Explosions can trigger distant block updates, other explosions and death effects.
        self.current_fuse_time
            .load(Ordering::Relaxed)
            .saturating_add(1)
            >= self.get_fuse()
    }

    fn mob_tick(&self, caller: &dyn EntityBase) {
        let living = &self.mob_entity.living_entity;
        if !living.is_alive() {
            return;
        }
        let entity = &living.entity;

        self.last_fuse_time.store(
            self.current_fuse_time.load(Ordering::Relaxed),
            Ordering::Relaxed,
        );

        if self.ignited.load(Ordering::Relaxed) {
            self.set_fuse_speed(1);
        }

        let fuse_speed = self.fuse_speed.load(Ordering::Relaxed);
        let current = self.current_fuse_time.load(Ordering::Relaxed);

        if fuse_speed > 0 && current == 0 {
            self.play_entity_sound(Sound::EntityCreeperPrimed, 1.0, 0.5);
            entity.emit_own_game_event(caller, GameEvent::PrimeFuse);
        }

        let fuse_time = self.fuse_time.load(Ordering::Relaxed);
        let new_fuse = current.wrapping_add(fuse_speed).max(0);
        self.current_fuse_time.store(new_fuse, Ordering::Relaxed);

        if new_fuse >= fuse_time {
            self.current_fuse_time.store(fuse_time, Ordering::Relaxed);
            self.explode();
        }
    }

    fn mob_interact(&self, player: &Arc<Player>, item_stack: &mut ItemStack) -> bool {
        self.mob_interact_with_hand(player, item_stack, Hand::Right)
            .unwrap_or(false)
    }

    fn mob_interact_with_hand(
        &self,
        player: &Arc<Player>,
        item_stack: &mut ItemStack,
        hand: Hand,
    ) -> Option<bool> {
        if !item_stack
            .item
            .has_tag(&tag::Item::MINECRAFT_CREEPER_IGNITERS)
        {
            return None;
        }
        let sound = if item_stack.item.id == Item::FIRE_CHARGE.id {
            Sound::ItemFirechargeUse
        } else {
            Sound::ItemFlintandsteelUse
        };
        let entity = self.get_entity();
        entity.world.load().play_sound_raw_expect(
            player,
            sound as u16,
            SoundCategory::Hostile,
            &entity.pos.load(),
            1.0,
            self.get_random().random::<f32>() * 0.4 + 0.8,
        );
        self.set_ignited(true);
        if item_stack.is_damageable() {
            let _ = player.damage_held_stack(item_stack, 1, hand);
        } else {
            item_stack.decrement_unless_creative(player.gamemode.load(), 1);
        }
        Some(true)
    }

    fn apply_mob_target(&self, target: Option<Arc<dyn EntityBase>>) {
        if target
            .as_ref()
            .is_none_or(|t| t.get_entity().entity_type != &EntityType::GOAT)
        {
            self.mob_entity.set_target(target);
        }
    }

    fn do_hurt_target(&self, _target: &dyn EntityBase) -> bool {
        true
    }

    fn killed_entity(&self, killed: &dyn EntityBase) -> bool {
        if !self.is_charged()
            || self.dropped_skulls.load(Ordering::Relaxed)
            || !Mob::should_drop_loot(self)
        {
            return true;
        }
        let victim = killed.get_entity();
        let world = victim.world.load();
        let Some(table) = world.get_loot_table("minecraft:charged_creeper/root") else {
            return true;
        };
        let params = LootContextParameters {
            world: Some(&world),
            this_entity: Some(killed),
            killer_entity: Some(self),
            direct_killer_entity: Some(self),
            killed_by_player: Some(false),
            damage_type: killed
                .get_living_entity()
                .and_then(LivingEntity::get_last_damage_type),
            position: Some(victim.pos.load()),
            ..Default::default()
        };
        for stack in generate_loot_from_handle(&table, rand::random(), &params) {
            if victim.try_spawn_at_location(stack) {
                self.dropped_skulls.store(true, Ordering::Relaxed);
            }
        }
        true
    }
}

impl CreeperEntity {
    pub fn is_charged(&self) -> bool {
        self.charged.load(Ordering::Relaxed)
    }

    pub fn set_charged(&self, charged: bool) {
        self.charged.store(charged, Ordering::Relaxed);
        let entity = &self.mob_entity.living_entity.entity;
        entity.set_synced_data(pumpkin_data::tracked_data::creeper::CHARGED, charged);
        if let Some(meta) = self.mob_metadata() {
            entity.send_bedrock_actor_data(&meta.to_bedrock_actor_data());
        }
    }

    pub fn is_ignited(&self) -> bool {
        self.ignited.load(Ordering::Relaxed)
    }

    pub fn set_ignited(&self, ignited: bool) {
        self.ignited.store(ignited, Ordering::Relaxed);
        let entity = &self.mob_entity.living_entity.entity;
        entity.set_synced_data(pumpkin_data::tracked_data::creeper::IS_IGNITED, ignited);
        if let Some(meta) = self.mob_metadata() {
            entity.send_bedrock_actor_data(&meta.to_bedrock_actor_data());
        }
    }

    #[must_use]
    pub fn get_swelling(&self, partial_tick: f32) -> f32 {
        pumpkin_util::math::lerp(
            partial_tick,
            self.last_fuse_time.load(Ordering::Relaxed) as f32,
            self.current_fuse_time.load(Ordering::Relaxed) as f32,
        ) / (self.get_fuse() as f32 - 2.0)
    }

    pub fn get_fuse(&self) -> i32 {
        self.fuse_time.load(Ordering::Relaxed)
    }

    pub fn set_fuse(&self, fuse: i32) {
        self.fuse_time.store(fuse, Ordering::Relaxed);
    }

    pub fn get_explosion_radius(&self) -> i32 {
        self.explosion_radius.load(Ordering::Relaxed)
    }

    pub fn set_explosion_radius(&self, radius: i32) {
        self.explosion_radius.store(radius, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::{goal::Goal, test_support};
    use crate::entity::item::ItemEntity;
    use crate::entity::r#type::from_type;
    use crate::test_support::TestWorld;
    use pumpkin_data::{dimension::Dimension, effect::StatusEffect, potion::Effect};
    use pumpkin_util::math::vector3::Vector3;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    const POS: Vector3<f64> = Vector3::new(0.5, 64.0, 0.5);

    #[tokio::test]
    async fn dying_targets_stop_swelling_and_dead_creepers_never_finish_the_fuse() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let creeper = CreeperEntity::new(Entity::new(world.clone(), POS, &EntityType::CREEPER));
        let victim = from_type(&EntityType::ZOMBIE, POS, &world, Uuid::new_v4());
        let living = victim.get_living_entity().ok_or("missing zombie")?;
        creeper.apply_mob_target(Some(victim.clone()));
        let goat = from_type(&EntityType::GOAT, POS, &world, Uuid::new_v4());
        creeper.apply_mob_target(Some(goat));
        let mut goal = CreeperIgniteGoal::new(Arc::downgrade(&creeper));
        assert!(goal.can_start(&*creeper));
        goal.start(&*creeper);
        let health = living.health.load();
        assert!(creeper.do_hurt_target(&*victim));
        assert_eq!(living.health.load(), health);
        living.set_health(0.0);
        creeper.set_fuse_speed(1);
        goal.tick(&*creeper);
        assert_eq!(creeper.fuse_speed.load(Ordering::Relaxed), -1);
        world.spawn_entity(creeper.clone());
        creeper.set_ignited(true);
        Mob::cause_fall_damage(&*creeper, &*creeper, 40.0, 1.0, DamageType::FALL);
        assert!(!creeper.mob_entity.living_entity.is_alive());
        for _ in 0..5 {
            creeper.mob_tick(&*creeper);
        }
        assert!(!creeper.get_entity().is_removed());
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn charged_creeper_drops_only_the_first_eligible_head() -> TestResult {
        let world = TestWorld::new();
        let killer = CreeperEntity::new(Entity::new(world.clone(), POS, &EntityType::CREEPER));
        killer.set_charged(true);
        for kind in [&EntityType::COW, &EntityType::ZOMBIE, &EntityType::SKELETON] {
            let victim = from_type(kind, POS, &world, Uuid::new_v4());
            assert!(killer.killed_entity(&*victim));
        }
        let drops = world.get_nearby_entities(POS, 2.0);
        let mut items = drops
            .values()
            .filter_map(|e| e.cast_any().downcast_ref::<ItemEntity>());
        let head = items.next().ok_or("no head drop")?;
        assert_eq!(
            head.get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .item
                .id,
            Item::ZOMBIE_HEAD.id
        );
        assert!(items.next().is_none());
        Ok(())
    }

    #[tokio::test]
    async fn ignition_consumes_the_held_item_and_cloud_uses_a_quarter_duration() -> TestResult {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Igniter")?;
        let creeper = CreeperEntity::new(Entity::new(world.clone(), POS, &EntityType::CREEPER));
        let mut charge = ItemStack::new(2, &Item::FIRE_CHARGE);
        assert_eq!(
            creeper.interact_with_hand(&player, &mut charge, Hand::Left),
            Some(true)
        );
        assert!(creeper.is_ignited());
        assert_eq!(charge.item_count, 1);
        let mut flint = ItemStack::new(1, &Item::FLINT_AND_STEEL);
        assert!(EntityBase::interact(&*creeper, &player, &mut flint));
        assert_eq!(flint.get_damage(), 1);
        player.gamemode.store(pumpkin_util::GameMode::Creative);
        assert!(EntityBase::interact(&*creeper, &player, &mut charge));
        assert_eq!(charge.item_count, 1);

        creeper.mob_entity.living_entity.add_effect(Effect {
            effect_type: &StatusEffect::SPEED,
            duration: 400,
            amplifier: 1,
            ambient: false,
            show_particles: true,
            show_icon: true,
            blend: false,
        });
        // Exercise the fuse and discard path without destroying blocks around the fixture.
        let mut saved = NbtCompound::new();
        saved.put_bool("ignited", true);
        saved.put_short("Fuse", 4);
        saved.put_byte("ExplosionRadius", 0);
        creeper.set_ignited(false);
        creeper.mob_read_nbt(&saved);
        world.spawn_entity(creeper.clone());
        creeper.mob_tick(&*creeper);
        assert_eq!(creeper.get_swelling(0.5), 0.25);
        for _ in 0..3 {
            creeper.mob_tick(&*creeper);
        }
        assert!(creeper.get_entity().is_removed());
        let nearby = world.get_nearby_entities(POS, 3.0);
        let cloud = nearby
            .values()
            .find(|e| e.get_entity().entity_type == &EntityType::AREA_EFFECT_CLOUD)
            .ok_or("missing cloud")?;
        let victim = from_type(
            &EntityType::COW,
            Vector3::new(2.0, 64.0, 0.5),
            &world,
            Uuid::new_v4(),
        );
        let stand = from_type(&EntityType::ARMOR_STAND, POS, &world, Uuid::new_v4());
        world.spawn_entity(stand.clone());
        world.spawn_entity(victim.clone());
        let living = victim.get_living_entity().ok_or("missing cow")?;
        for _ in 0..9 {
            cloud.tick(&**cloud, &server);
        }
        assert!(!living.has_effect(&StatusEffect::SPEED));
        cloud.tick(&**cloud, &server);
        let effect = living
            .get_effect(&StatusEffect::SPEED)
            .ok_or("missing speed")?;
        assert_eq!((effect.duration, effect.amplifier), (100, 1));
        assert!(
            !stand
                .get_living_entity()
                .is_some_and(|living| living.has_effect(&StatusEffect::SPEED))
        );
        server.shutdown().await;
        Ok(())
    }
}
