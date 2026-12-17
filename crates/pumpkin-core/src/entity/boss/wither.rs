use crossbeam::atomic::AtomicCell;
use rand::RngExt;
use std::sync::{
    Arc, Mutex, Weak,
    atomic::{AtomicI32, Ordering},
};
use uuid::Uuid;

use pumpkin_data::{
    Block,
    damage::DamageType,
    entity::EntityType,
    game_event::GameEvent,
    item::Item,
    item_stack::ItemStack,
    sound::Sound,
    tag::{self, Taggable},
    tracked_data,
    world::WorldEvent,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::{
    Difficulty,
    math::{position::BlockPos, vector3::Vector3},
    text::TextComponent,
};
use pumpkin_world::world::BlockFlags;

use crate::{
    entity::{
        Entity, EntityBase,
        ai::behavior::hunting::{self, Hunt},
        ai::control::flying_move_control::FlyingMoveControl,
        ai::goal::{
            Controls, Goal, look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
            ranged_attack::RangedAttackGoal, revenge::RevengeGoal,
            water_avoiding_random_flying::WaterAvoidingRandomFlyingGoal,
        },
        ai::pathfinder::Navigator,
        ai::target_match::TargetMatch,
        ai::target_predicate::TargetPredicate,
        living::LivingEntity,
        mob::{Mob, MobEntity, RangedAttackMob},
        player::Player,
        projectile::wither_skull::WitherSkullEntity,
    },
    world::{
        ExplosionInteraction,
        bossbar::{Bossbar, BossbarColor, BossbarDivisions, BossbarFlags},
        game_event::GameEventContext,
    },
};

const INVULNERABLE_TICKS: i32 = 220;

const WITHER_HUNTS: &[Hunt] = &[Hunt::new(
    2,
    TargetMatch::AllExcept(&tag::EntityType::MINECRAFT_WITHER_FRIENDS),
    false,
)
.every(0)
.matching(|_hunter, target, _world| is_attackable(target))];

/// Vanilla `attackable()`: false only for armor stands.
fn is_attackable(target: &LivingEntity) -> bool {
    target.entity.entity_type != &EntityType::ARMOR_STAND
}

pub struct WitherEntity {
    pub mob_entity: MobEntity,
    pub invulnerable_ticks: AtomicI32,
    pub destroy_blocks_tick: AtomicI32,
    pub next_head_update: [AtomicI32; 2],
    pub idle_head_updates: [AtomicI32; 2],
    pub alternative_targets: [AtomicI32; 3],
    pub bossbar_uuid: Uuid,
    // A viewer can leave the world before the next tick removes its bar.
    pub(crate) bossbar_players: Mutex<Vec<Weak<Player>>>,
    bossbar_progress: AtomicCell<f32>,
    last_bossbar: Mutex<(Arc<Option<TextComponent>>, f32)>,
}

impl WitherEntity {
    pub fn new(mut entity: Entity) -> Arc<Self> {
        entity.behavior = Some(Arc::new(super::BossBehavior::Wither));
        let mut mob_entity = MobEntity::new(entity);
        *mob_entity
            .move_control
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Box::new(FlyingMoveControl::new(10, false));
        let navigator = mob_entity
            .navigator
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *navigator = Navigator::flying();
        navigator.set_can_open_doors(false);
        navigator.set_can_float(true);
        let wither = Self {
            mob_entity,
            invulnerable_ticks: AtomicI32::new(0),
            destroy_blocks_tick: AtomicI32::new(0),
            next_head_update: [AtomicI32::new(0), AtomicI32::new(0)],
            idle_head_updates: [AtomicI32::new(0), AtomicI32::new(0)],
            alternative_targets: [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)],
            bossbar_uuid: Uuid::new_v4(),
            bossbar_players: Mutex::new(Vec::new()),
            bossbar_progress: AtomicCell::new(1.0),
            last_bossbar: Mutex::new((Arc::new(None), 1.0)),
        };
        let mob_arc = Arc::new(wither);
        let mob_weak: Weak<dyn Mob> = {
            let mob_arc: Arc<dyn Mob> = mob_arc.clone();
            Arc::downgrade(&mob_arc)
        };

        {
            let goal_selector = &mob_arc.mob_entity.goals_selector;
            let target_selector = &mob_arc.mob_entity.target_selector;

            let ranged: Arc<dyn RangedAttackMob> = mob_arc.clone();
            goal_selector.add_goal(0, Box::new(WitherDoNothingGoal(Arc::downgrade(&mob_arc))));
            goal_selector.add_goal(
                2,
                Box::new(RangedAttackGoal::new(
                    Arc::downgrade(&ranged),
                    1.0,
                    40,
                    20.0,
                )),
            );
            goal_selector.add_goal(5, Box::new(WaterAvoidingRandomFlyingGoal::new(1.0)));
            goal_selector.add_goal(
                6,
                LookAtEntityGoal::with_default(mob_weak, &EntityType::PLAYER, 8.0),
            );
            goal_selector.add_goal(7, Box::new(RandomLookAroundGoal::default()));

            target_selector.add_goal(1, Box::new(RevengeGoal::new(true)));
            hunting::apply(target_selector, &mob_arc.mob_entity, WITHER_HUNTS);
        };

        mob_arc
    }

    #[must_use]
    pub fn get_invulnerable_ticks(&self) -> i32 {
        self.invulnerable_ticks.load(Ordering::Relaxed)
    }

    pub fn set_invulnerable_ticks(&self, ticks: i32) {
        self.invulnerable_ticks.store(ticks, Ordering::Relaxed);
        self.mob_entity
            .living_entity
            .entity
            .set_synced_data(tracked_data::wither::DATA_ID_INV, VarInt(ticks));
    }

    #[must_use]
    pub fn get_alternative_target(&self, head: usize) -> i32 {
        if head < 3 {
            self.alternative_targets[head].load(Ordering::Relaxed)
        } else {
            0
        }
    }

    pub fn set_alternative_target(&self, head: usize, entity_id: i32) {
        if head < 3 {
            let old = self.alternative_targets[head].swap(entity_id, Ordering::Relaxed);
            if old != entity_id {
                let tracker_id = match head {
                    0 => tracked_data::wither::DATA_TARGET_A,
                    1 => tracked_data::wither::DATA_TARGET_B,
                    _ => tracked_data::wither::DATA_TARGET_C,
                };
                self.mob_entity
                    .living_entity
                    .entity
                    .set_synced_data(tracker_id, VarInt(entity_id));
            }
        }
    }

    #[must_use]
    pub fn is_powered(&self) -> bool {
        let living = &self.mob_entity.living_entity;
        living.health.load() <= living.get_max_health() / 2.0
    }

    pub fn make_invulnerable(&self) {
        self.set_invulnerable_ticks(INVULNERABLE_TICKS);
        self.bossbar_progress.store(0.0);
        self.mob_entity
            .living_entity
            .set_health(self.mob_entity.living_entity.get_max_health() / 3.0);
    }

    #[must_use]
    pub fn can_destroy(block: &Block) -> bool {
        !block.is_air() && !block.has_tag(&tag::Block::MINECRAFT_WITHER_IMMUNE)
    }

    fn head_position(&self, head: usize) -> Vector3<f64> {
        let entity = self.get_entity();
        let pos = entity.pos.load();
        let scale = f64::from(entity.scale.load());
        if head == 0 {
            return Vector3::new(pos.x, pos.y + 3.0 * scale, pos.z);
        }
        let angle = (entity.body_yaw.load() + 180.0 * (head - 1) as f32).to_radians();
        let (sin, cos) = angle.sin_cos();
        Vector3::new(
            pos.x + f64::from(cos) * 1.3 * scale,
            pos.y + 2.2 * scale,
            pos.z + f64::from(sin) * 1.3 * scale,
        )
    }

    fn shoot_at(&self, head: usize, target: &Entity) {
        let mut pos = target.pos.load();
        pos.y += target.get_eye_height() * 0.5;
        self.shoot_skull(
            head,
            pos,
            head == 0 && self.get_random().random::<f32>() < 0.001,
        );
    }

    fn shoot_skull(&self, head: usize, target: Vector3<f64>, dangerous: bool) {
        let entity = &self.mob_entity.living_entity.entity;
        let world = entity.world.load();

        if !entity.silent.load(Ordering::Relaxed) {
            world.sync_world_event(WorldEvent::SoundWitherBossShoot, entity.block_pos.load(), 0);
        }

        let head_pos = self.head_position(head);
        let normalized_dir = (target - head_pos).normalize();
        let skull_entity = Entity::from_uuid(
            Uuid::new_v4(),
            (*world).clone(),
            head_pos,
            &EntityType::WITHER_SKULL,
        );
        let skull = Arc::new(WitherSkullEntity::new_shot(
            skull_entity,
            entity,
            dangerous,
            normalized_dir,
        ));
        world.spawn_entity(skull);
    }

    fn make_bossbar(&self) -> Bossbar {
        Bossbar {
            uuid: self.bossbar_uuid,
            // Vanilla names the boss event after `getDisplayName()`.
            title: self.get_display_name(),
            health: 1.0,
            color: BossbarColor::Purple,
            division: BossbarDivisions::NoDivision,
            flags: BossbarFlags::DARKEN_SKY,
        }
    }

    fn update_bossbar(&self, world: &Arc<crate::world::World>, progress: f32) {
        let entity = self.get_entity();
        let tracked = world.entity_tracker.get_tracked_entity(entity.entity_id);
        let players = world.players.load();
        let name = entity.custom_name.load_full();
        let (name_changed, progress_changed) = {
            let mut last = self
                .last_bossbar
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changes = (!Arc::ptr_eq(&last.0, &name), last.1 != progress);
            *last = (name, progress);
            changes
        };
        let current: Vec<_> = players
            .iter()
            .filter(|p| {
                tracked
                    .as_ref()
                    .is_some_and(|tracked| tracked.is_seen_by(&p.gameprofile.id))
            })
            .collect();
        let mut viewers = self
            .bossbar_players
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let unchanged = current
            .iter()
            .copied()
            .map(Arc::as_ptr)
            .eq(viewers.iter().map(Weak::as_ptr));
        let mut departed = if unchanged {
            if !name_changed && !progress_changed {
                return;
            }
            None
        } else {
            Some(std::mem::replace(
                &mut *viewers,
                current.iter().copied().map(Arc::downgrade).collect(),
            ))
        };
        drop(viewers);
        for player in current {
            if let Some(previous) = &mut departed {
                if let Some(index) = previous
                    .iter()
                    .position(|viewer| viewer.as_ptr() == Arc::as_ptr(player))
                {
                    previous.swap_remove(index);
                } else {
                    let mut bar = self.make_bossbar();
                    bar.health = progress;
                    player.send_bossbar(&bar);
                    continue;
                }
            }
            if name_changed {
                player.update_bossbar_title(&self.bossbar_uuid, self.make_bossbar().title);
            }
            if progress_changed {
                player.update_bossbar_health(&self.bossbar_uuid, progress);
            }
        }
        if let Some(departed) = departed {
            for player in departed.iter().filter_map(Weak::upgrade) {
                player.remove_bossbar(self.bossbar_uuid);
            }
        }
    }

    fn remove_all_bossbar(&self) {
        let previous = std::mem::take(
            &mut *self
                .bossbar_players
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for player in previous.iter().filter_map(Weak::upgrade) {
            player.remove_bossbar(self.bossbar_uuid);
        }
    }

    fn tick_wither_movement(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        let mut movement = entity.velocity.load().multiply(1.0, 0.6, 1.0);
        let target_id = self.get_alternative_target(0);
        if target_id > 0
            && let Some(target) = entity.world.load().get_entity_by_id(target_id)
        {
            let target_pos = target.get_entity().pos.load();
            let pos = entity.pos.load();
            if pos.y < target_pos.y || (!self.is_powered() && pos.y < target_pos.y + 5.0) {
                movement.y = movement.y.max(0.0);
                movement.y += 0.3 - movement.y * 0.6;
            }
            let delta = Vector3::new(target_pos.x - pos.x, 0.0, target_pos.z - pos.z);
            if delta.horizontal_length_squared() > 9.0 {
                let direction = delta.normalize();
                movement.x += direction.x * 0.3 - movement.x * 0.6;
                movement.z += direction.z * 0.3 - movement.z * 0.6;
            }
        }
        entity.velocity.store(movement);
        if movement.horizontal_length_squared() > 0.05 {
            let yaw = (movement.z.atan2(movement.x).to_degrees() as f32) - 90.0;
            entity.set_rotation(yaw, entity.pitch.load());
        }
    }

    fn destroy_blocks(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let width = (entity.width() / 2.0 + 1.0).floor() as i32;
        let height = entity.height().floor() as i32;
        let pos = entity.block_pos.load().0;
        let mut destroyed = false;
        for bpos in BlockPos::between_closed_coords(
            pos.x - width,
            pos.y,
            pos.z - width,
            pos.x + width,
            pos.y + height,
            pos.z + width,
        ) {
            let (block, state) = world.get_block_and_state(&bpos);
            if Self::can_destroy(block)
                && world
                    .break_block_if_state(&bpos, state.id, BlockFlags::NOTIFY_ALL, Some(self))
                    .is_some()
            {
                world.emit_game_event_with_context(
                    GameEvent::BlockDestroy.name(),
                    bpos.to_centered_f64(),
                    &GameEventContext::new(Some(self), Some(state)),
                );
                destroyed = true;
            }
        }
        if destroyed && !entity.silent.load(Ordering::Relaxed) {
            world.sync_world_event(
                WorldEvent::SoundWitherBlockBreak,
                entity.block_pos.load(),
                0,
            );
        }
    }

    fn tick_spawn_charge(&self, invul: i32, tick_count: i32) {
        let entity = self.get_entity();
        let world = entity.world.load();
        let new_count = invul - 1;
        let progress = (1.0 - (new_count as f32) / INVULNERABLE_TICKS as f32).clamp(0.0, 1.0);
        self.bossbar_progress.store(progress);

        if new_count <= 0 {
            let pos = entity.pos.load();
            let eye_y = pos.y + entity.get_eye_height();
            world.explode_from(
                self,
                Vector3::new(pos.x, eye_y, pos.z),
                7.0,
                ExplosionInteraction::Mob,
            );

            if !entity.silent.load(Ordering::Relaxed) {
                world.sync_global_world_event(
                    WorldEvent::SoundWitherBossSpawn,
                    entity.block_pos.load(),
                    0,
                );
            }
        }

        self.set_invulnerable_ticks(new_count);
        if tick_count % 10 == 0 {
            self.mob_entity.living_entity.heal_naturally(10.0);
        }
    }

    fn tick_wither(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        let invul = self.get_invulnerable_ticks();
        let tick_count = entity.tick_count.load(Ordering::Relaxed);

        if invul > 0 {
            self.tick_spawn_charge(invul, tick_count);
        } else {
            let world = entity.world.load();
            let living = &self.mob_entity.living_entity;

            // Side heads attack logic
            let difficulty = world.level_info.load().difficulty;
            let wither_pos = entity.pos.load();

            // TODO: draws from the shared `ThreadRng`; switch to the per-entity
            // `LegacyRand` once `Mob::get_random` provides it (see the TODO there).
            for i in 1..=2 {
                let next_update = self.next_head_update[i - 1].load(Ordering::Relaxed);
                if tick_count >= next_update {
                    let rand_delay = self.get_random().random_range(0..10);
                    self.next_head_update[i - 1]
                        .store(tick_count + 10 + rand_delay, Ordering::Relaxed);

                    if (difficulty == Difficulty::Normal || difficulty == Difficulty::Hard)
                        && self.idle_head_updates[i - 1].fetch_add(1, Ordering::Relaxed) > 15
                    {
                        let (xt, yt, zt) = (
                            wither_pos.x + self.get_random().random_range(-10.0..10.0),
                            wither_pos.y + self.get_random().random_range(-5.0..5.0),
                            wither_pos.z + self.get_random().random_range(-10.0..10.0),
                        );
                        self.shoot_skull(i + 1, Vector3::new(xt, yt, zt), true);
                        self.idle_head_updates[i - 1].store(0, Ordering::Relaxed);
                    }

                    let head_target_id = self.get_alternative_target(i);
                    if head_target_id > 0 {
                        let head_target = world.get_entity_by_id(head_target_id);
                        if let Some(target) = head_target {
                            let t_pos = target.get_entity().pos.load();
                            if self.can_attack(target.as_ref())
                                && (wither_pos - t_pos).length_squared() <= 900.0
                                && self.has_line_of_sight(target.get_entity())
                            {
                                // Vanilla numbers side target slots 1/2 but fires from heads 2/3.
                                self.shoot_at(i + 1, target.get_entity());
                                let next_delay = 40 + self.get_random().random_range(0..20);
                                self.next_head_update[i - 1]
                                    .store(tick_count + next_delay, Ordering::Relaxed);
                                self.idle_head_updates[i - 1].store(0, Ordering::Relaxed);
                            } else {
                                self.set_alternative_target(i, 0);
                            }
                        } else {
                            self.set_alternative_target(i, 0);
                        }
                    } else {
                        // Vanilla `TARGETING_CONDITIONS`: combat test within 20, players included.
                        let search_box = entity.bounding_box.load().expand(20.0, 8.0, 20.0);
                        let predicate =
                            TargetPredicate::create_attackable().set_base_max_distance(20.0);
                        let mut candidates = world.get_entities_at_box(&search_box);
                        candidates.extend(
                            world
                                .get_players_at_box(&search_box)
                                .into_iter()
                                .map(|player| player as Arc<dyn EntityBase>),
                        );
                        candidates.retain(|candidate| {
                            let candidate_entity = candidate.get_entity();
                            !candidate_entity
                                .entity_type
                                .has_tag(&tag::EntityType::MINECRAFT_WITHER_FRIENDS)
                                && candidate.get_living_entity().is_some_and(is_attackable)
                                && predicate.test(&world, Some(self), candidate.as_ref())
                        });

                        if !candidates.is_empty() {
                            let idx = self.get_random().random_range(0..candidates.len());
                            self.set_alternative_target(i, candidates[idx].get_entity().entity_id);
                        }
                    }
                }
            }

            self.set_alternative_target(
                0,
                self.mob_entity
                    .get_target()
                    .map_or(0, |target| target.get_entity().entity_id),
            );

            let destroy_tick = self.destroy_blocks_tick.load(Ordering::Relaxed);
            if destroy_tick > 0 {
                let next_destroy = destroy_tick - 1;
                self.destroy_blocks_tick
                    .store(next_destroy, Ordering::Relaxed);

                if next_destroy == 0 && world.level_info.load().game_rules.mob_griefing {
                    self.destroy_blocks();
                }
            }

            if tick_count % 20 == 0 {
                living.heal_naturally(1.0);
            }
            let max_health = living.get_max_health();
            let health = living.health.load();
            let progress = if max_health > 0.0 {
                (health / max_health).clamp(0.0, 1.0)
            } else {
                0.0
            };
            self.bossbar_progress.store(progress);
        }
    }
}

impl Mob for WitherEntity {
    fn mob_can_ride(&self, _vehicle: &dyn EntityBase) -> bool {
        false
    }

    fn on_removed(&self) {
        self.remove_all_bossbar();
    }

    fn remove_when_far_away(&self, _distance_sq: f64) -> bool {
        false
    }

    fn mob_can_use_portal(&self) -> bool {
        false
    }

    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob_entity
    }

    fn mob_init_data_tracker(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        entity.set_synced_data(
            tracked_data::wither::DATA_TARGET_A,
            VarInt(self.get_alternative_target(0)),
        );
        entity.set_synced_data(
            tracked_data::wither::DATA_TARGET_B,
            VarInt(self.get_alternative_target(1)),
        );
        entity.set_synced_data(
            tracked_data::wither::DATA_TARGET_C,
            VarInt(self.get_alternative_target(2)),
        );
        entity.set_synced_data(
            tracked_data::wither::DATA_ID_INV,
            VarInt(self.get_invulnerable_ticks()),
        );
    }

    fn mob_tick(&self, _caller: &dyn EntityBase) {
        // Vanilla `checkDespawn` keeps the Wither active.
        self.mob_entity
            .living_entity
            .no_action_time
            .store(0, Ordering::Relaxed);
        // Vanilla `aiStep` keeps steering toward the last target during the death animation.
        self.tick_wither_movement();
    }

    fn custom_server_ai_step(&self, _caller: &dyn EntityBase) {
        self.tick_wither();
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        EntityType::WITHER.ambient_sound
    }

    fn pre_damage_with_context(
        &self,
        damage_type: DamageType,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.is_invulnerable_to(&damage_type, source, cause)
            || damage_type.has_tag(&tag::DamageType::MINECRAFT_WITHER_IMMUNE_TO)
            || (self.get_invulnerable_ticks() > 0
                && !damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY))
            || cause.or(source).is_some_and(|attacker| {
                let kind = attacker.get_entity().entity_type;
                kind == &EntityType::WITHER
                    || kind.has_tag(&tag::EntityType::MINECRAFT_WITHER_FRIENDS)
            })
        {
            return false;
        }
        if self.is_powered()
            && source.is_some_and(|direct| {
                let kind = direct.get_entity().entity_type;
                kind == &EntityType::ARROW
                    || kind == &EntityType::SPECTRAL_ARROW
                    || kind == &EntityType::TRIDENT
                    || kind == &EntityType::WIND_CHARGE
                    || kind == &EntityType::ICE_BALL
            })
        {
            return false;
        }

        true
    }

    fn on_damage_attempt(&self, _damage_type: DamageType, _cause: Option<&dyn EntityBase>) {
        if self.destroy_blocks_tick.load(Ordering::Relaxed) <= 0 {
            self.destroy_blocks_tick.store(20, Ordering::Relaxed);
        }

        for idle in &self.idle_head_updates {
            idle.fetch_add(3, Ordering::Relaxed);
        }
    }

    fn pre_drop_death_loot(&self) {
        if Mob::should_drop_loot(self) {
            self.get_entity().spawn_at_location_with_lifetime(
                ItemStack::new(1, &Item::NETHER_STAR),
                Vector3::default(),
                true,
            );
        }
    }

    fn post_tick(&self) {
        let entity = &self.mob_entity.living_entity.entity;
        if self.mob_entity.living_entity.is_alive() {
            self.update_bossbar(&entity.world.load(), self.bossbar_progress.load());
        } else {
            self.remove_all_bossbar();
        }
    }

    fn mob_write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("Invul", self.get_invulnerable_ticks());
    }

    fn mob_read_nbt(&self, nbt: &NbtCompound) {
        self.set_invulnerable_ticks(nbt.get_int("Invul").unwrap_or_default());
    }
}

impl RangedAttackMob for WitherEntity {
    fn perform_ranged_attack(&self, target: &Arc<dyn EntityBase>, _power: f32) {
        self.shoot_at(0, target.get_entity());
    }
}

struct WitherDoNothingGoal(Weak<WitherEntity>);

impl Goal for WitherDoNothingGoal {
    fn can_start(&mut self, _mob: &dyn Mob) -> bool {
        self.0
            .upgrade()
            .is_some_and(|wither| wither.get_invulnerable_ticks() > 0)
    }

    fn controls(&self) -> Controls {
        Controls::MOVE | Controls::JUMP | Controls::LOOK
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{ai::test_support, r#type::from_type};
    use crate::plugin::{
        EventPriority, EventRwHandler, api::events::entity::entity_damage::EntityDamageEvent,
    };
    use crate::server::Server;
    use futures::future::BoxFuture;
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
    use std::sync::atomic::AtomicBool;
    use tokio::io::BufReader;

    struct CancelFirstHit(AtomicBool);

    impl EventRwHandler<EntityDamageEvent> for CancelFirstHit {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntityDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.swap(false, Ordering::Relaxed) {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn immune_and_cancelled_arrows_do_not_trigger_wither_retaliation()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let pos = Vector3::new(0.0, 64.0, 0.0);
        let wither = WitherEntity::new(Entity::new(world.clone(), pos, &EntityType::WITHER));
        assert!(world.add_entity_silent(wither.clone()));
        let arrow = from_type(&EntityType::ARROW, pos, &world, Uuid::new_v4());
        let skeleton = from_type(&EntityType::SKELETON, pos, &world, Uuid::new_v4());
        let hit = |owner: Option<&dyn EntityBase>| {
            wither.damage_with_context(
                wither.as_ref(),
                2.0,
                DamageType::ARROW,
                None,
                Some(arrow.as_ref()),
                owner,
            )
        };
        let living = &wither.mob_entity.living_entity;
        let half = living.get_max_health() / 2.0;
        living.set_health(half + 1.0);
        assert!(!hit(Some(skeleton.as_ref())));
        living.set_health(half);
        assert!(!hit(None));
        living.set_health(half + 1.0);
        server
            .plugin_manager
            .register_blocking::<EntityDamageEvent, _>(
                Arc::new(CancelFirstHit(AtomicBool::new(true))),
                EventPriority::Normal,
                None,
            );
        assert!(!hit(None));
        assert_eq!(wither.destroy_blocks_tick.load(Ordering::Relaxed), 0);
        assert!(
            wither
                .idle_head_updates
                .iter()
                .all(|idle| idle.load(Ordering::Relaxed) == 0)
        );
        assert!(hit(None));
        assert_eq!(wither.destroy_blocks_tick.load(Ordering::Relaxed), 20);
        assert!(
            wither
                .idle_head_updates
                .iter()
                .all(|idle| idle.load(Ordering::Relaxed) == 3)
        );
        // Vanilla increments the counters before checking the hurt cooldown. The hit above
        // left the Wither powered, which would reject the arrow before the counters.
        living.set_health(half + 1.0);
        assert!(!hit(None));
        assert!(
            wither
                .idle_head_updates
                .iter()
                .all(|idle| idle.load(Ordering::Relaxed) == 6)
        );
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn leaving_the_world_removes_the_wither_bar() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = test_support::java_sound_recipient(&server, &world, "WitherViewer")?;
        let client = player.client.java().ok_or("Missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(BufReader::new(peer));
        let wither = WitherEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.0, 64.0, 0.0),
            &EntityType::WITHER,
        ));
        assert!(world.spawn_entity(wither.clone()));
        let tracked = world
            .entity_tracker
            .get_tracked_entity(wither.get_entity().entity_id)
            .ok_or("Missing tracked Wither")?;
        tracked.add_pairing(&player);
        wither.post_tick();
        world
            .remove_player(&player, false)
            .await
            .ok_or("Missing viewer")?;
        wither.post_tick();
        assert!(client.try_send_packet(&CKeepAlive::new(1)));
        let packets =
            test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 1)
                .await?;
        let actions: Vec<_> = packets
            .iter()
            .filter(|packet| packet.id == pumpkin_data::packet::clientbound::play::BOSS_EVENT.0)
            .filter_map(|packet| {
                packet
                    .payload
                    .as_ref()
                    .strip_prefix(wither.bossbar_uuid.as_bytes().as_slice())?
                    .first()
                    .copied()
            })
            .collect();
        assert_eq!(actions, [0, 1], "expected one Add followed by one Remove");
        server.shutdown().await;
        Ok(())
    }
}
