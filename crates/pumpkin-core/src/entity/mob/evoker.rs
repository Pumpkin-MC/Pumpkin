use std::collections::HashSet;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Weak};

use crossbeam::atomic::AtomicCell;

use pumpkin_data::BlockDirection;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dye_color::DyeColor;
use pumpkin_data::entity::EntityType;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::Sound;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rand::RngExt;
use uuid::Uuid;

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::brain::BrainState;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::living::LivingEntity;
use crate::entity::mob::spawn::{EntitySpawnReason, SpawnGroupData};
use crate::entity::mob::vex::VexEntity;
use crate::entity::passive::sheep::SheepEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, look_at_entity::LookAtEntityGoal, swim::SwimGoal,
        wander_around::WanderAroundGoal,
    },
    mob::{
        Mob, MobEntity,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider, RaiderCelebrationGoal,
            RaiderData, RaiderMoveThroughVillageGoal,
        },
    },
    projectile::evoker_fangs::EvokerFangsEntity,
};
use crate::world::World;
use crate::world::game_event::GameEventContext;
use crate::world::raid::Raid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum IllagerSpell {
    None = 0,
    SummonVex = 1,
    Fangs = 2,
    Wololo = 3,
    Disappear = 4,
    Blindness = 5,
}

impl IllagerSpell {
    #[must_use]
    pub const fn from_u8(val: u8) -> Self {
        match val {
            1 => Self::SummonVex,
            2 => Self::Fangs,
            3 => Self::Wololo,
            4 => Self::Disappear,
            5 => Self::Blindness,
            _ => Self::None,
        }
    }
}

const EVOKER_FLEES: &[Flee] = &[
    Flee::new(2, TargetMatch::Type(&EntityType::PLAYER), 8.0, 0.6, 1.0),
    raider::flee_creaking(3, 0.6, 1.0),
];

const EVOKER_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, false).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), false),
];

pub struct EvokerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    spell_casting_tick_count: AtomicI32,
    current_spell: AtomicU8,
    wololo_target_id: AtomicCell<Option<i32>>,
}

impl EvokerEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let mob_entity = MobEntity::new(entity);
        let evoker = Self {
            mob_entity,
            raider_data: RaiderData::default(),
            spell_casting_tick_count: AtomicI32::new(0),
            current_spell: AtomicU8::new(IllagerSpell::None as u8),
            wololo_target_id: AtomicCell::new(None),
        };
        let mob_arc = Arc::new(evoker);
        let mob_weak: Weak<Self> = Arc::downgrade(&mob_arc);
        let mob_interface_weak: Weak<dyn Mob> = {
            let mob_dyn: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_dyn)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;

            goal_selector.add_goal(0, Box::new(SwimGoal::default()));
            goal_selector.add_goal(1, Box::new(EvokerCastingSpellGoal::new(mob_weak.clone())));
            goal_selector.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal));
            fleeing::apply(goal_selector, EVOKER_FLEES);
            goal_selector.add_goal(3, Box::new(PathfindToRaidGoal::default()));
            goal_selector.add_goal(4, Box::new(EvokerSummonSpellGoal::new(mob_weak.clone())));
            goal_selector.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
            goal_selector.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
            goal_selector.add_goal(5, Box::new(EvokerAttackSpellGoal::new(mob_weak.clone())));
            goal_selector.add_goal(5, Box::new(RaiderCelebrationGoal));
            goal_selector.add_goal(6, Box::new(EvokerWololoSpellGoal::new(mob_weak)));
            goal_selector.add_goal(8, Box::new(WanderAroundGoal::new(0.6)));
            goal_selector.add_goal(
                9,
                Box::new(LookAtEntityGoal::new(
                    mob_interface_weak.clone(),
                    &EntityType::PLAYER,
                    3.0,
                    1.0,
                    false,
                )),
            );
            goal_selector.add_goal(
                10,
                Box::new(LookAtEntityGoal::matching(
                    mob_interface_weak,
                    TargetMatch::Mob,
                    8.0,
                    0.02,
                    false,
                )),
            );

            let target_selector = &mob_arc.mob_entity.target_selector;
            target_selector.add_goal(1, raider::revenge_goal());
            hunting::apply(target_selector, &mob_arc.mob_entity, EVOKER_HUNTS);
        };

        mob_arc
    }

    #[must_use]
    pub fn is_casting_spell(&self) -> bool {
        self.spell_casting_tick_count.load(Ordering::Relaxed) > 0
    }

    pub fn set_is_casting_spell(&self, spell: IllagerSpell) {
        self.current_spell.store(spell as u8, Ordering::Relaxed);
        let entity = &self.mob_entity.living_entity.entity;
        entity.set_synced_data(tracked_data::evoker::DATA_SPELL_CASTING_ID, spell as i8);
    }

    #[must_use]
    pub fn get_current_spell(&self) -> IllagerSpell {
        IllagerSpell::from_u8(self.current_spell.load(Ordering::Relaxed))
    }

    #[must_use]
    pub fn get_spell_casting_time(&self) -> i32 {
        self.spell_casting_tick_count.load(Ordering::Relaxed)
    }

    pub fn set_spell_casting_time(&self, ticks: i32) {
        self.spell_casting_tick_count
            .store(ticks, Ordering::Relaxed);
    }

    fn wololo_target(&self) -> Option<Arc<dyn EntityBase>> {
        let target_id = self.wololo_target_id.load()?;
        let entity = &self.mob_entity.living_entity.entity;
        let world = entity.world.load();
        world
            .get_entity_by_id(target_id)
            .filter(|e| e.get_living_entity().is_some_and(LivingEntity::is_alive))
    }
}

impl Mob for EvokerEntity {
    fn as_patrolling_monster(&self) -> Option<&dyn PatrollingMonster> {
        Some(self)
    }

    fn as_raider(&self) -> Option<&dyn Raider> {
        Some(self)
    }

    fn finalize_spawn(
        &self,
        world: &Arc<World>,
        reason: EntitySpawnReason,
        group_data: Option<SpawnGroupData>,
    ) -> Option<SpawnGroupData> {
        self.set_can_join_raid(true);
        if !matches!(
            reason,
            EntitySpawnReason::Patrol | EntitySpawnReason::Event | EntitySpawnReason::Structure
        ) && self.get_random().random::<f32>() < 0.06
            && self.can_be_leader()
        {
            self.set_patrol_leader(true);
        }
        if self.is_patrol_leader() {
            self.mob_entity.set_item_slot_and_drop_when_killed(
                &EquipmentSlot::HEAD,
                raider::create_ominous_banner(),
            );
        }
        if reason == EntitySpawnReason::Patrol {
            self.set_patrolling(true);
        }
        self.default_finalize_spawn(world, group_data)
    }

    fn remove_when_far_away(&self, distance_sq: f64) -> bool {
        if let Some(raid_id) = self.raider_data.raid_id.load()
            && self
                .get_entity()
                .world
                .load()
                .raids
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(raid_id)
                .is_some_and(Raid::is_active)
        {
            return false;
        }
        !self.is_patrolling() || distance_sq > 16_384.0
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(Sound::EntityEvokerAmbient)
    }

    fn can_attack(&self, target: &dyn EntityBase) -> bool {
        if TargetMatch::VILLAGER_LIKE.matches(target.get_entity().entity_type)
            && target
                .get_living_entity()
                .is_some_and(LivingEntity::is_baby)
        {
            return false;
        }
        self.can_attack_base(target)
    }

    fn mob_considers_entity_as_ally(
        &self,
        other: &dyn EntityBase,
        _brain: Option<&BrainState>,
    ) -> Option<bool> {
        let self_id = self.get_entity().entity_id;
        let is_direct_ally = |candidate: &dyn EntityBase| {
            let candidate_entity = candidate.get_entity();
            candidate_entity.entity_id == self_id
                || (candidate_entity
                    .entity_type
                    .has_tag(&tag::EntityType::MINECRAFT_ILLAGER_FRIENDS)
                    && self.get_team_name().is_none()
                    && candidate.get_team_name().is_none())
                || self.is_on_same_team(candidate)
        };

        if is_direct_ally(other) {
            return Some(true);
        }

        // Walk Vex owner chains iteratively so crafted owner cycles cannot recurse unboundedly.
        let mut visited = HashSet::new();
        visited.insert(other.get_entity().entity_id);
        let world = self.get_entity().world.load();
        let mut current = other
            .cast_any()
            .downcast_ref::<VexEntity>()
            .and_then(|vex| vex.owner().get(&world));
        while let Some(owner) = current {
            if !visited.insert(owner.get_entity().entity_id) {
                return None;
            }
            if is_direct_ally(owner.as_ref()) {
                return Some(true);
            }
            current = owner
                .cast_any()
                .downcast_ref::<VexEntity>()
                .and_then(|vex| vex.owner().get(&world));
        }
        None
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        nbt.put_int("SpellTicks", self.get_spell_casting_time());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        self.set_spell_casting_time(nbt.get_numeric_int("SpellTicks").unwrap_or(0));
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        let prev = self.spell_casting_tick_count.load(Ordering::Relaxed);
        if prev > 0 {
            self.spell_casting_tick_count
                .store(prev - 1, Ordering::Relaxed);
            if prev == 1 {
                self.set_is_casting_spell(IllagerSpell::None);
            }
        }
    }
}

impl PatrollingMonster for EvokerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for EvokerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityEvokerCelebrate
    }
}

fn living_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
    mob.get_mob_entity().get_target().filter(|target| {
        target
            .get_living_entity()
            .is_some_and(LivingEntity::is_alive)
    })
}

pub struct EvokerCastingSpellGoal {
    evoker: Weak<EvokerEntity>,
}

impl EvokerCastingSpellGoal {
    #[must_use]
    pub const fn new(evoker: Weak<EvokerEntity>) -> Self {
        Self { evoker }
    }
}

impl Goal for EvokerCastingSpellGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        self.evoker
            .upgrade()
            .is_some_and(|evoker| evoker.is_casting_spell())
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        self.evoker
            .upgrade()
            .is_some_and(|evoker| evoker.is_casting_spell())
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity().steered().navigator().stop();
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(evoker) = self.evoker.upgrade() else {
            return;
        };
        let look_target = mob
            .get_mob_entity()
            .get_target()
            .or_else(|| evoker.wololo_target());
        if let Some(target) = look_target {
            mob.get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at_entity_with_range(
                    &target,
                    mob.get_max_head_rotation(),
                    mob.get_max_look_pitch_change(),
                );
        }
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        if let Some(evoker) = self.evoker.upgrade() {
            evoker.set_is_casting_spell(IllagerSpell::None);
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}

pub struct EvokerAttackSpellGoal {
    evoker: Weak<EvokerEntity>,
    warmup_delay: i32,
    next_attack_tick: i32,
}

impl EvokerAttackSpellGoal {
    #[must_use]
    pub const fn new(evoker: Weak<EvokerEntity>) -> Self {
        Self {
            evoker,
            warmup_delay: 0,
            next_attack_tick: 0,
        }
    }

    fn create_spell_entity(
        evoker: &EvokerEntity,
        x: f64,
        z: f64,
        min_y: f64,
        max_y: f64,
        angle_rad: f32,
        warmup_delay: u32,
    ) {
        let evoker_ent = &evoker.mob_entity.living_entity.entity;
        let world = evoker_ent.world.load();
        let mut pos = BlockPos(Vector3::new(
            x.floor() as i32,
            max_y.floor() as i32,
            z.floor() as i32,
        ));
        let floor_min_y = min_y.floor() as i32 - 1;
        let mut found = false;
        let mut y_offset = 0.0;

        loop {
            let below = pos.down();
            let below_state = world.get_block_state(&below);
            if below_state.is_side_solid(BlockDirection::Up) {
                let state = world.get_block_state(&pos);
                if !state.is_air()
                    && let Some(max_top) = state
                        .get_block_collision_shapes_at(&pos)
                        .map(|shape| shape.max.y)
                        .reduce(f64::max)
                {
                    y_offset = max_top;
                }
                found = true;
                break;
            }
            pos = below;
            if pos.0.y < floor_min_y {
                break;
            }
        }

        if found {
            let spawn_pos = Vector3::new(x, f64::from(pos.0.y) + y_offset, z);
            let entity = Entity::from_uuid(
                Uuid::new_v4(),
                world.clone(),
                spawn_pos,
                &EntityType::EVOKER_FANGS,
            );
            let fangs = Arc::new(EvokerFangsEntity::new(
                entity,
                warmup_delay,
                angle_rad.to_degrees(),
                Some(evoker_ent),
            ));
            if world.spawn_entity(fangs) {
                let source: &dyn EntityBase = evoker;
                world.emit_game_event_with_context(
                    GameEvent::EntityPlace.name(),
                    spawn_pos,
                    &GameEventContext {
                        source_entity: Some(source),
                    },
                );
            }
        }
    }
}

impl Goal for EvokerAttackSpellGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(evoker) = self.evoker.upgrade() else {
            return false;
        };
        if evoker.is_casting_spell() {
            return false;
        }
        let entity = &evoker.mob_entity.living_entity.entity;
        if entity.tick_count.load(Ordering::Relaxed) < self.next_attack_tick {
            return false;
        }
        living_target(mob).is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.warmup_delay > 0 && living_target(mob).is_some()
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.warmup_delay = self.get_tick_count(20);
        if let Some(evoker) = self.evoker.upgrade() {
            evoker.set_spell_casting_time(40);
            let age = evoker
                .mob_entity
                .living_entity
                .entity
                .tick_count
                .load(Ordering::Relaxed);
            self.next_attack_tick = age + 100;
            evoker.set_is_casting_spell(IllagerSpell::Fangs);
            mob.play_entity_sound(Sound::EntityEvokerPrepareAttack, 1.0, 1.0);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.warmup_delay -= 1;
        if self.warmup_delay != 0 {
            return;
        }
        let Some(evoker) = self.evoker.upgrade() else {
            return;
        };
        let Some(target) = living_target(mob) else {
            return;
        };

        mob.play_entity_sound(Sound::EntityEvokerCastSpell, 1.0, 1.0);

        let evoker_pos = evoker.mob_entity.living_entity.entity.pos.load();
        let target_pos = target.get_entity().pos.load();

        let min_y = evoker_pos.y.min(target_pos.y);
        let max_y = evoker_pos.y.max(target_pos.y) + 1.0;
        let angle_towards_target =
            (target_pos.z - evoker_pos.z).atan2(target_pos.x - evoker_pos.x) as f32;
        let dist_sq = evoker_pos.squared_distance_to_vec(&target_pos);

        if dist_sq < 9.0 {
            for i in 0..5 {
                let angle = angle_towards_target + (i as f32) * std::f32::consts::PI * 0.4;
                Self::create_spell_entity(
                    &evoker,
                    evoker_pos.x + f64::from(angle.cos()) * 1.5,
                    evoker_pos.z + f64::from(angle.sin()) * 1.5,
                    min_y,
                    max_y,
                    angle,
                    0,
                );
            }

            for i in 0..8 {
                let angle = angle_towards_target + (i as f32) * TAU / 8.0 + TAU / 5.0;
                Self::create_spell_entity(
                    &evoker,
                    evoker_pos.x + f64::from(angle.cos()) * 2.5,
                    evoker_pos.z + f64::from(angle.sin()) * 2.5,
                    min_y,
                    max_y,
                    angle,
                    3,
                );
            }
        } else {
            for i in 0..16 {
                let reach = 1.25 * f64::from(i + 1);
                Self::create_spell_entity(
                    &evoker,
                    evoker_pos.x + f64::from(angle_towards_target.cos()) * reach,
                    evoker_pos.z + f64::from(angle_towards_target.sin()) * reach,
                    min_y,
                    max_y,
                    angle_towards_target,
                    i,
                );
            }
        }
    }
}

pub struct EvokerSummonSpellGoal {
    evoker: Weak<EvokerEntity>,
    warmup_delay: i32,
    next_attack_tick: i32,
}

impl EvokerSummonSpellGoal {
    #[must_use]
    pub const fn new(evoker: Weak<EvokerEntity>) -> Self {
        Self {
            evoker,
            warmup_delay: 0,
            next_attack_tick: 0,
        }
    }
}

impl Goal for EvokerSummonSpellGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(evoker) = self.evoker.upgrade() else {
            return false;
        };
        if evoker.is_casting_spell() {
            return false;
        }
        let entity = &evoker.mob_entity.living_entity.entity;
        if entity.tick_count.load(Ordering::Relaxed) < self.next_attack_tick {
            return false;
        }
        if living_target(mob).is_none() {
            return false;
        }
        let world = entity.world.load();
        let bb = entity.bounding_box.load().expand_all(16.0);
        let mut vex_targeting =
            TargetPredicate::create_non_attackable().set_base_max_distance(16.0);
        vex_targeting.respects_visibility = false;
        vex_targeting.use_distance_scaling_factor = false;
        let vex_count = world
            .get_entities_at_box(&bb)
            .iter()
            .filter(|e| {
                *e.get_entity().entity_type == EntityType::VEX
                    && e.get_living_entity().is_some_and(|living| {
                        vex_targeting.test(&world, Some(&evoker.mob_entity.living_entity), living)
                    })
            })
            .count();
        (mob.get_random().random_range(0..8) + 1) as usize > vex_count
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.warmup_delay > 0 && living_target(mob).is_some()
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.warmup_delay = self.get_tick_count(20);
        if let Some(evoker) = self.evoker.upgrade() {
            evoker.set_spell_casting_time(100);
            let age = evoker
                .mob_entity
                .living_entity
                .entity
                .tick_count
                .load(Ordering::Relaxed);
            self.next_attack_tick = age + 340;
            evoker.set_is_casting_spell(IllagerSpell::SummonVex);
            mob.play_entity_sound(Sound::EntityEvokerPrepareSummon, 1.0, 1.0);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.warmup_delay -= 1;
        if self.warmup_delay != 0 {
            return;
        }
        let Some(evoker) = self.evoker.upgrade() else {
            return;
        };
        mob.play_entity_sound(Sound::EntityEvokerCastSpell, 1.0, 1.0);

        let evoker_ent = &evoker.mob_entity.living_entity.entity;
        let world = evoker_ent.world.load_full();
        let base_block = evoker_ent.block_pos.load();
        let evoker_team = evoker.get_team_name();

        for _ in 0..3 {
            let (dx, dz, life_ticks) = {
                let mut rng = mob.get_random();
                (
                    rng.random_range(0..5) - 2,
                    rng.random_range(0..5) - 2,
                    20 * (30 + rng.random_range(0..90)),
                )
            };
            let spawn_block = BlockPos(Vector3::new(
                base_block.0.x + dx,
                base_block.0.y + 1,
                base_block.0.z + dz,
            ));
            let spawn_pos = Vector3::new(
                f64::from(spawn_block.0.x) + 0.5,
                f64::from(spawn_block.0.y),
                f64::from(spawn_block.0.z) + 0.5,
            );

            let vex_entity =
                Entity::from_uuid(Uuid::new_v4(), world.clone(), spawn_pos, &EntityType::VEX);
            let vex = VexEntity::new(vex_entity);
            vex.finalize_spawn(&world, EntitySpawnReason::MobSummoned, None);
            vex.set_owner(evoker_ent);
            vex.set_bound_origin(spawn_block);
            vex.set_limited_life(life_ticks);

            let vex_uuid = vex.get_entity().entity_uuid.to_string();
            if world.spawn_entity(vex) {
                if let Some(ref team_name) = evoker_team {
                    let mut scoreboard = world
                        .scoreboard
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    scoreboard.add_player_to_team(&world, team_name, vex_uuid);
                }
                let source: &dyn EntityBase = evoker.as_ref();
                world.emit_game_event_with_context(
                    GameEvent::EntityPlace.name(),
                    spawn_pos,
                    &GameEventContext {
                        source_entity: Some(source),
                    },
                );
            }
        }
    }
}

pub struct EvokerWololoSpellGoal {
    evoker: Weak<EvokerEntity>,
    warmup_delay: i32,
    next_attack_tick: i32,
}

impl EvokerWololoSpellGoal {
    #[must_use]
    pub const fn new(evoker: Weak<EvokerEntity>) -> Self {
        Self {
            evoker,
            warmup_delay: 0,
            next_attack_tick: 0,
        }
    }
}

impl Goal for EvokerWololoSpellGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let Some(evoker) = self.evoker.upgrade() else {
            return false;
        };
        if evoker.is_casting_spell() || evoker.mob_entity.get_target().is_some() {
            return false;
        }
        let entity = &evoker.mob_entity.living_entity.entity;
        if entity.tick_count.load(Ordering::Relaxed) < self.next_attack_tick {
            return false;
        }
        let world = entity.world.load();
        if !world.level_info.load().game_rules.mob_griefing {
            return false;
        }

        let bb = entity.bounding_box.load().expand(16.0, 4.0, 16.0);
        let wololo_targeting = TargetPredicate::create_non_attackable().set_base_max_distance(16.0);
        let blue_sheep: Vec<i32> = world
            .get_entities_at_box(&bb)
            .into_iter()
            .filter_map(|cand| {
                if *cand.get_entity().entity_type != EntityType::SHEEP {
                    return None;
                }
                let living = cand.get_living_entity()?;
                if !wololo_targeting.test(&world, Some(&evoker.mob_entity.living_entity), living) {
                    return None;
                }
                let sheep = cand.cast_any().downcast_ref::<SheepEntity>()?;
                (sheep.get_color() == DyeColor::Blue as u8).then_some(cand.get_entity().entity_id)
            })
            .collect();

        if blue_sheep.is_empty() {
            return false;
        }

        let picked = blue_sheep[mob.get_random().random_range(0..blue_sheep.len())];
        evoker.wololo_target_id.store(Some(picked));
        true
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        self.warmup_delay > 0
            && self
                .evoker
                .upgrade()
                .is_some_and(|evoker| evoker.wololo_target().is_some())
    }

    fn start(&mut self, mob: &dyn Mob) {
        self.warmup_delay = self.get_tick_count(40);
        if let Some(evoker) = self.evoker.upgrade() {
            evoker.set_spell_casting_time(60);
            let age = evoker
                .mob_entity
                .living_entity
                .entity
                .tick_count
                .load(Ordering::Relaxed);
            self.next_attack_tick = age + 140;
            evoker.set_is_casting_spell(IllagerSpell::Wololo);
            mob.play_entity_sound(Sound::EntityEvokerPrepareWololo, 1.0, 1.0);
        }
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        if let Some(evoker) = self.evoker.upgrade() {
            evoker.wololo_target_id.store(None);
        }
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.warmup_delay -= 1;
        if self.warmup_delay != 0 {
            return;
        }
        let Some(evoker) = self.evoker.upgrade() else {
            return;
        };
        mob.play_entity_sound(Sound::EntityEvokerCastSpell, 1.0, 1.0);

        if let Some(target) = evoker.wololo_target()
            && let Some(sheep) = target.cast_any().downcast_ref::<SheepEntity>()
        {
            sheep.set_color(DyeColor::Red as u8);
        }
    }
}
