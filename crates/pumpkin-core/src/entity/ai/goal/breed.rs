use std::sync::{Arc, Weak};

use uuid::Uuid;

use pumpkin_data::entity::EntityStatus;
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use rand::RngExt;

use crate::entity::ai::target_match::{SearchArea, TargetMatch};
use crate::entity::ai::target_predicate::TargetPredicate;
use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::entity::passive::animal::Animal;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::{EntityBase, ai::pathfinder::NavigatorGoal, mob::Mob, r#type::from_type};

use super::{Controls, Goal, GoalReach};

const PARTNER_RANGE: f64 = 8.0;

pub struct BreedGoal {
    speed: f64,
    partners: Option<TargetMatch>,
    mate: Option<Weak<dyn EntityBase>>,
    timer: i32,
}

impl BreedGoal {
    #[must_use]
    pub fn new(speed: f64) -> Box<Self> {
        Box::new(Self {
            speed,
            partners: None,
            mate: None,
            timer: 0,
        })
    }

    /// Searches `partners` instead of the mob's own type.
    #[must_use]
    pub fn with_partners(speed: f64, partners: TargetMatch) -> Box<Self> {
        Box::new(Self {
            speed,
            partners: Some(partners),
            mate: None,
            timer: 0,
        })
    }

    #[must_use]
    pub fn partner(&self) -> Option<Arc<dyn EntityBase>> {
        self.mate.as_ref().and_then(Weak::upgrade)
    }

    fn find_mate(&self, mob: &dyn Mob) -> Option<Arc<dyn EntityBase>> {
        let mob_entity = mob.get_mob_entity();
        if !mob_entity.is_in_love() {
            return None;
        }

        let entity = mob.get_entity();
        let world = entity.world.load();
        // Vanilla `PARTNER_TARGETING`: 8 blocks, seen or not, an invisible partner counts less.
        let conditions = TargetPredicate::create_non_attackable()
            .ignore_visibility()
            .set_base_max_distance(PARTNER_RANGE);
        let area = SearchArea::from_feet(entity, PARTNER_RANGE, PARTNER_RANGE);

        let animal = mob.as_animal();
        let partners = self
            .partners
            .unwrap_or(TargetMatch::Type(entity.entity_type));
        partners.find_nearest(&world, &area, |candidate| {
            animal.is_none_or(|animal| animal.can_mate(candidate))
                && candidate.is_in_love()
                && candidate.is_breeding_ready()
                && !candidate.is_panicking()
                && conditions.test(&world, Some(mob), candidate)
        })
    }

    /// Calls `on_no_offspring` after approved breeding when the animal produces no baby.
    /// The caller provides its own handling for the animal's no-offspring state.
    pub(crate) fn breed(
        mob: &dyn Mob,
        mate: &dyn EntityBase,
        on_no_offspring: impl FnOnce(&dyn Animal),
    ) {
        let mob_entity = mob.get_mob_entity();
        let entity = mob.get_entity();
        let world = entity.world.load();
        let world_full = entity.world.load_full();
        let parent_pos = entity.pos.load();

        let animal = mob.as_animal();
        let baby = match animal {
            Some(animal) if !animal.spawns_offspring() => None,
            Some(animal) => Some(animal.get_breed_offspring(mate)),
            None => Some(from_type(
                entity.entity_type,
                parent_pos,
                &world,
                Uuid::new_v4(),
            )),
        };
        // Vanilla `getBreedOffspring` returns null without a baby form: no offspring.
        if baby
            .as_ref()
            .is_some_and(|baby| !baby.get_mob().is_some_and(Mob::spawn_as_baby))
        {
            return;
        }
        let experience = mob.get_random().random_range(1..8);
        let Some(experience) = mob.approve_breeding(
            mate.get_entity().entity_id,
            baby.as_ref().map_or(-1, |baby| baby.get_entity().entity_id),
            experience,
        ) else {
            // Cancelled: end love mode with the usual cooldown, a plugin resets it if wanted.
            mob_entity.reset_love_ticks();
            mob_entity
                .breeding_cooldown
                .store(6000, std::sync::atomic::Ordering::Relaxed);
            mate.reset_love();
            mate.set_breeding_cooldown(6000);
            return;
        };

        // Both parents' online breeders, vanilla's love causes.
        let online = |uuid: &Uuid| world.get_player_by_uuid(*uuid).is_some();
        let first = mob_entity.breeder.load().filter(online);
        let second = mate
            .get_mob()
            .and_then(|mate| mate.get_mob_entity().breeder.load())
            .filter(|uuid| online(uuid) && first != Some(*uuid));
        if let Some(baby_mob) = baby.as_ref().and_then(|baby| baby.get_mob()) {
            for breeder in first.into_iter().chain(second) {
                baby_mob.on_bred_by(breeder);
            }
        }

        // Vanilla `getLoveCause`: this parent's breeder, else the mate's.
        let love_cause = first.or(second);
        if let Some(player) = love_cause.and_then(|uuid| world.get_player_by_uuid(uuid)) {
            player.increment_stat(
                pumpkin_data::statistic::StatisticCategory::Custom,
                pumpkin_data::statistic::CustomStatistic::AnimalsBred as i32,
                1,
            );
            player.trigger_advancement(AdvancementTrigger::BredAnimal {
                parent_type: format!("minecraft:{}", entity.entity_type.resource_name),
            });
        }

        mob_entity.reset_love_ticks();
        mob_entity
            .breeding_cooldown
            .store(6000, std::sync::atomic::Ordering::Relaxed);

        mate.reset_love();
        mate.set_breeding_cooldown(6000);

        if let Some(baby) = baby {
            world_full.spawn_entity(baby);
        } else if let Some(animal) = animal {
            on_no_offspring(animal);
        }

        if animal.is_none_or(Animal::shows_breeding_hearts) {
            world_full.send_entity_status(
                entity,
                EntityStatus::InLoveHearts,
                ActorEventID::InLoveHearts,
            );
        }
        if world.level_info.load().game_rules.mob_drops
            && let Ok(experience) = u32::try_from(experience)
            && experience > 0
        {
            ExperienceOrbEntity::spawn(&world_full, parent_pos, experience);
        }
    }
}

impl Goal for BreedGoal {
    fn tick_reach(&self, mob: &dyn Mob, running: bool) -> Option<GoalReach> {
        let mob_entity = mob.get_mob_entity();
        let world = mob.get_entity().world.load();
        let mut links: Vec<i32> = self
            .mate
            .as_ref()
            .and_then(Weak::upgrade)
            .map(|mate| mate.get_entity().entity_id)
            .into_iter()
            .collect();
        if running {
            // Both parents' breeders get trust, stats and the advancement.
            let mate_breeder = self.mate.as_ref().and_then(Weak::upgrade).and_then(|mate| {
                mate.get_mob()
                    .and_then(|m| m.get_mob_entity().breeder.load())
            });
            for breeder in [mob_entity.breeder.load(), mate_breeder]
                .into_iter()
                .flatten()
            {
                if let Some(player) = world.get_player_by_uuid(breeder) {
                    links.push(player.entity_id());
                }
            }
        }
        let searching = !running && mob_entity.is_breeding_ready() && mob_entity.is_in_love();
        Some(GoalReach {
            entities: if searching { PARTNER_RANGE } else { 0.0 },
            speed: if running || searching {
                self.speed
            } else {
                0.0
            },
            links,
            ..GoalReach::default()
        })
    }

    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let mob_entity = mob.get_mob_entity();
        if !mob_entity.is_breeding_ready() || !mob_entity.is_in_love() {
            return false;
        }

        self.mate = self.find_mate(mob).as_ref().map(Arc::downgrade);
        self.mate.is_some()
    }

    fn should_continue(&mut self, _mob: &dyn Mob) -> bool {
        let Some(mate) = self.mate.as_ref().and_then(Weak::upgrade) else {
            return false;
        };

        if !mate.get_entity().is_alive() || mate.is_panicking() {
            return false;
        }

        mate.is_in_love() && self.timer < 60
    }

    fn start(&mut self, _mob: &dyn Mob) {
        self.timer = 0;
    }

    fn stop(&mut self, _mob: &dyn Mob) {
        self.mate = None;
        self.timer = 0;
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(mate) = self.mate.as_ref().and_then(Weak::upgrade) else {
            return;
        };

        let mob_entity = mob.get_mob_entity();
        let mate_pos = mate.get_entity().pos.load();

        {
            let mut look_control = mob_entity
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            look_control.look_at_entity(mob, &mate);
        };

        let my_pos = mob.get_entity().pos.load();
        let dist_sq = my_pos.squared_distance_to_vec(&mate_pos);

        {
            let steered = mob_entity.steered();
            let mut navigator = steered.navigator();
            navigator.set_progress(NavigatorGoal::new(my_pos, mate_pos, self.speed));
        };

        self.timer += 1;

        if self.timer >= self.get_tick_count(60) && dist_sq < 9.0 {
            Self::breed(mob, mate.as_ref(), |animal| {
                animal.on_bred_without_offspring(None);
            });
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::LOOK
    }
}
