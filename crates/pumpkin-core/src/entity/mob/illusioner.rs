use std::sync::{
    Arc,
    atomic::{AtomicI32, Ordering::Relaxed},
};

use pumpkin_data::{
    data_component_impl::EquipmentSlot,
    dimension::Dimension,
    effect::StatusEffect,
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    potion::Effect,
    sound::Sound,
    tag::{self, Taggable},
    tracked_data,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{Difficulty, math::position::BlockPos};

use crate::entity::ai::behavior::fleeing::{self, Flee};
use crate::entity::ai::behavior::hunting::{self, Hunt};
use crate::entity::ai::brain::BrainState;
use crate::entity::ai::target_match::TargetMatch;
use crate::entity::{
    Entity, EntityBase,
    ai::goal::{
        Controls, Goal, bow_attack::BowAttackGoal, look_at_entity::LookAtEntityGoal,
        swim::SwimGoal, wander_around::WanderAroundGoal,
    },
    living::LivingEntity,
    mob::{
        Mob, MobEntity,
        equipment::RegionalDifficulty,
        evoker::IllagerSpell,
        patrol::{LongDistancePatrolGoal, PatrolData, PatrollingMonster},
        raider::{
            self, ObtainRaidLeaderBannerGoal, PathfindToRaidGoal, Raider, RaiderCelebrationGoal,
            RaiderData, RaiderMoveThroughVillageGoal,
        },
        spawn::{EntitySpawnReason, SpawnGroupData},
    },
    projectile::arrow::ArrowEntity,
};
use crate::world::World;

#[cfg(test)]
mod tests;

const ILLUSIONER_FLEES: &[Flee] = &[raider::flee_creaking(3, 1.0, 1.2)];

const ILLUSIONER_HUNTS: &[Hunt] = &[
    Hunt::new(2, TargetMatch::Type(&EntityType::PLAYER), true).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::VILLAGER_LIKE, false).forget_unseen_after(300),
    Hunt::new(3, TargetMatch::Type(&EntityType::IRON_GOLEM), false).forget_unseen_after(300),
];

pub struct IllusionerEntity {
    pub mob_entity: MobEntity,
    pub raider_data: RaiderData,
    spell_ticks: Arc<AtomicI32>,
}

impl IllusionerEntity {
    #[must_use]
    pub fn new(entity: Entity) -> Arc<Self> {
        let illusioner = Arc::new(Self {
            mob_entity: MobEntity::new(entity),
            raider_data: RaiderData::default(),
            spell_ticks: Arc::new(AtomicI32::new(0)),
        });
        let mob: Arc<dyn Mob> = illusioner.clone();
        let mob_weak = Arc::downgrade(&mob);
        let goals = &illusioner.mob_entity.goals_selector;
        goals.add_goal(4, Box::new(LongDistancePatrolGoal::new(0.7, 0.595)));
        goals.add_goal(1, Box::new(ObtainRaidLeaderBannerGoal));
        goals.add_goal(3, Box::new(PathfindToRaidGoal::default()));
        goals.add_goal(4, Box::new(RaiderMoveThroughVillageGoal::new(1.05)));
        goals.add_goal(5, Box::new(RaiderCelebrationGoal));

        goals.add_goal(0, Box::new(SwimGoal::default()));
        goals.add_goal(
            1,
            Box::new(CastingSpellGoal(illusioner.spell_ticks.clone())),
        );
        fleeing::apply(goals, ILLUSIONER_FLEES);
        goals.add_goal(
            4,
            Box::new(UseSpellGoal::new(&illusioner.spell_ticks, Spell::Mirror)),
        );
        goals.add_goal(
            5,
            Box::new(UseSpellGoal::new(
                &illusioner.spell_ticks,
                Spell::Blindness { last_target_id: 0 },
            )),
        );
        goals.add_goal(6, Box::new(BowAttackGoal::fixed_interval(0.5, 20, 15.0)));
        goals.add_goal(8, Box::new(WanderAroundGoal::new(0.6)));
        goals.add_goal(
            9,
            Box::new(LookAtEntityGoal::new(
                mob_weak.clone(),
                &EntityType::PLAYER,
                3.0,
                1.0,
                false,
            )),
        );
        goals.add_goal(
            10,
            Box::new(LookAtEntityGoal::matching(
                mob_weak,
                TargetMatch::Mob,
                8.0,
                0.02,
                false,
            )),
        );

        let targets = &illusioner.mob_entity.target_selector;
        targets.add_goal(1, raider::revenge_goal());
        hunting::apply(targets, &illusioner.mob_entity, ILLUSIONER_HUNTS);
        illusioner
    }
}

impl Mob for IllusionerEntity {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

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
        self.mob_entity
            .set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(1, &Item::BOW));
        self.set_can_join_raid(true);
        if !matches!(
            reason,
            EntitySpawnReason::Patrol | EntitySpawnReason::Event | EntitySpawnReason::Structure
        ) && rand::random::<f32>() < 0.06
            && self.can_be_leader()
        {
            self.get_patrol_data().patrol_leader.store(true, Relaxed);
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

    fn get_arrow(&self, arrow: ArrowEntity) -> ArrowEntity {
        if let Some(weapon) = arrow.get_weapon_item() {
            let piercing =
                crate::enchantment::EnchantmentHelper::process_projectile_piercing(&weapon, 0);
            if piercing > 0 {
                arrow.set_pierce_level(piercing);
            }
        }
        arrow
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        Some(Sound::EntityIllusionerAmbient)
    }

    fn get_walk_target_value(&self, pos: &BlockPos) -> f32 {
        super::monster_walk_target_value(self, pos)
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
        (other
            .get_entity()
            .entity_type
            .has_tag(&tag::EntityType::MINECRAFT_ILLAGER_FRIENDS)
            && self.get_team_name().is_none()
            && other.get_team_name().is_none())
        .then_some(true)
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        if self.spell_ticks.load(Relaxed) > 0 {
            self.spell_ticks.fetch_sub(1, Relaxed);
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        self.write_raider_nbt(nbt);
        nbt.put_int("SpellTicks", self.spell_ticks.load(Relaxed));
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.read_raider_nbt(nbt);
        let living = &self.mob_entity.living_entity;
        living
            .entity
            .set_invisible(living.has_effect(&StatusEffect::INVISIBILITY));
        living.sync_effect_particles();
        self.spell_ticks
            .store(nbt.get_numeric_int("SpellTicks").unwrap_or(0), Relaxed);
    }
}

impl PatrollingMonster for IllusionerEntity {
    fn get_patrol_data(&self) -> &PatrolData {
        &self.raider_data.patrol_data
    }
}

impl Raider for IllusionerEntity {
    fn get_raider_data(&self) -> &RaiderData {
        &self.raider_data
    }

    fn get_celebrate_sound(&self) -> Sound {
        Sound::EntityIllusionerAmbient
    }
}

struct CastingSpellGoal(Arc<AtomicI32>);

impl Goal for CastingSpellGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        self.0.load(Relaxed) > 0
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }

    fn start(&mut self, mob: &dyn Mob) {
        mob.get_mob_entity()
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .stop();
    }

    fn tick(&mut self, mob: &dyn Mob) {
        if let Some(target) = mob.get_mob_entity().get_target() {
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

    fn stop(&mut self, mob: &dyn Mob) {
        mob.get_entity().set_synced_data(
            tracked_data::illusioner::DATA_SPELL_CASTING_ID,
            IllagerSpell::None as i8,
        );
    }
}

enum Spell {
    Mirror,
    Blindness { last_target_id: i32 },
}

struct UseSpellGoal {
    spell: Spell,
    spell_ticks: Arc<AtomicI32>,
    warmup: i32,
    next_cast_tick: i32,
}

impl UseSpellGoal {
    fn new(spell_ticks: &Arc<AtomicI32>, spell: Spell) -> Self {
        Self {
            spell,
            spell_ticks: spell_ticks.clone(),
            warmup: 0,
            next_cast_tick: 0,
        }
    }

    fn local_difficulty(world: &Arc<World>, pos: BlockPos) -> RegionalDifficulty {
        let overworld = world
            .server
            .upgrade()
            .map(|server| server.get_world_from_dimension(&Dimension::OVERWORLD));
        let clock = overworld.as_deref().unwrap_or(world);
        let (inhabited_time, moon_brightness) = world
            .level
            .loaded_chunks
            .get(&pos.chunk_position())
            .map_or((0, 0.0), |chunk| {
                let has_moon = world.dimension.timelines.is_some_and(|timelines| {
                    timelines.strip_prefix('#').map_or_else(
                        || matches!(timelines, "minecraft:moon" | "moon"),
                        |tag| {
                            pumpkin_data::tag::get_tag_values(
                                pumpkin_data::tag::RegistryKey::Timeline,
                                tag,
                            )
                            .is_some_and(|entries| entries.contains(&"moon"))
                        },
                    )
                });
                // Dimensions without a moon timeline use the default full moon.
                let brightness = if has_moon {
                    clock.get_moon_brightness(&pos)
                } else {
                    1.0
                };
                (chunk.inhabited_time.load(Relaxed), brightness)
            });
        RegionalDifficulty::calculate(
            world.level_info.load().difficulty,
            clock.get_time_of_day(),
            inhabited_time,
            moon_brightness,
        )
    }

    fn living_target(mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
        mob.get_mob_entity().get_target().filter(|target| {
            target
                .get_living_entity()
                .is_some_and(LivingEntity::is_alive)
        })
    }
}

impl Goal for UseSpellGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let entity = mob.get_entity();
        if self.spell_ticks.load(Relaxed) > 0
            || entity.tick_count.load(Relaxed) < self.next_cast_tick
        {
            return false;
        }
        let Some(target) = Self::living_target(mob) else {
            return false;
        };
        match self.spell {
            Spell::Mirror => !mob
                .get_mob_entity()
                .living_entity
                .has_effect(&StatusEffect::INVISIBILITY),
            Spell::Blindness { last_target_id } => {
                target.get_entity().entity_id != last_target_id
                    && Self::local_difficulty(&entity.world.load_full(), entity.block_pos.load())
                        .effective_difficulty
                        > f32::from(Difficulty::Normal as u8)
            }
        }
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        self.warmup > 0 && Self::living_target(mob).is_some()
    }

    fn start(&mut self, mob: &dyn Mob) {
        let (id, sound, interval) = match &mut self.spell {
            Spell::Mirror => (
                IllagerSpell::Disappear,
                Sound::EntityIllusionerPrepareMirror,
                340,
            ),
            Spell::Blindness { last_target_id } => {
                if let Some(target) = mob.get_mob_entity().get_target() {
                    *last_target_id = target.get_entity().entity_id;
                }
                (
                    IllagerSpell::Blindness,
                    Sound::EntityIllusionerPrepareBlindness,
                    180,
                )
            }
        };
        self.warmup = self.get_tick_count(20);
        self.spell_ticks.store(20, Relaxed);
        let entity = mob.get_entity();
        self.next_cast_tick = entity.tick_count.load(Relaxed) + interval;
        mob.play_entity_sound(sound, 1.0, 1.0);
        entity.set_synced_data(tracked_data::illusioner::DATA_SPELL_CASTING_ID, id as i8);
    }

    fn tick(&mut self, mob: &dyn Mob) {
        self.warmup -= 1;
        if self.warmup != 0 {
            return;
        }
        match self.spell {
            Spell::Mirror => {
                // The Java client renders and moves the four images of the invisible entity.
                mob.get_mob_entity()
                    .living_entity
                    .add_effect(spell_effect(&StatusEffect::INVISIBILITY, 1200));
            }
            Spell::Blindness { .. } => {
                if let Some(target) = mob.get_mob_entity().get_target()
                    && let Some(living) = target.get_living_entity()
                {
                    living.add_effect_with_source(
                        spell_effect(&StatusEffect::BLINDNESS, 400),
                        Some(mob),
                    );
                }
            }
        }
        mob.play_entity_sound(Sound::EntityIllusionerCastSpell, 1.0, 1.0);
    }
}

const fn spell_effect(effect_type: &'static StatusEffect, duration: i32) -> Effect {
    Effect {
        effect_type,
        duration,
        amplifier: 0,
        ambient: false,
        show_particles: true,
        show_icon: true,
        blend: false,
    }
}
