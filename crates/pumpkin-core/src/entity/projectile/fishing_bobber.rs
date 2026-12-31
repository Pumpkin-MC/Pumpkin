use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam::atomic::AtomicCell;

use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::entity::item::ItemEntity;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::entity::projectile::owner::ProjectileOwner;
use crate::entity::projectile::{
    ProjectileHit, get_hit_result_on_move_vector, hit_target_or_deflect_self, update_rotation,
};
use crate::plugin::player::fish::{PlayerFishEvent, PlayerFishState};
use crate::world::World;
use crate::world::loot::{LootContextParameters, LootTableHandle, generate_loot_from_handle};
use crate::{
    entity::{Entity, EntityBase, RemovalReason, living::LivingEntity, player::Player},
    server::Server,
};
use pumpkin_data::Block;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::{EntityStatus, EntityType};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::particle::Particle;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::statistic::{CustomStatistic, StatisticCategory};
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::tracked_data::fishing_bobber::{DATA_BITING, HOOKED_ENTITY};
use pumpkin_protocol::bedrock::server::ActorEventID;
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::math::{atan2, cos, signum, sin};
use pumpkin_util::random::RandomImpl;
use pumpkin_util::random::legacy_rand::LegacyRand;
use pumpkin_world::clip::ClipBlock;

/// Vanilla `(float) (Math.PI / 180.0)`.
const DEG_TO_RAD: f32 = (std::f64::consts::PI / 180.0) as f32;

/// Vanilla `FishingHook.FishHookState`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HookState {
    Flying,
    HookedInEntity,
    Bobbing { out_of_water_time: u8 },
}

/// Vanilla `FishingHook.OpenWaterType`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenWaterType {
    AboveWater,
    InsideWater,
    Invalid,
}

enum CatchOutcome {
    Cancelled,
    WorldChanged,
    Applied(i32),
}

struct ReelGuard<'a>(&'a AtomicBool);

impl Drop for ReelGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct FishingBobberEntity {
    pub entity: Entity,
    pub owner: ProjectileOwner,
    owner_id: i32,
    hand: Hand,
    hooked_entity_id: AtomicI32,
    state: AtomicCell<HookState>,
    life: AtomicI32,
    wait_countdown: AtomicI32,
    bite_countdown: AtomicI32,
    hook_countdown: AtomicI32,
    fish_angle: AtomicCell<f32>,
    open_water: AtomicBool,
    luck: i32,
    lure_speed: i32,
    synchronized_random: Mutex<LegacyRand>,
    /// Set while a reel resolves, so a listener that uses the rod again cannot reel twice.
    reeling: AtomicBool,
}

impl FishingBobberEntity {
    const GRAVITY: f64 = 0.03f32 as f64;
    const INERTIA: f64 = 0.92;
    const MAX_OUT_OF_WATER_TIME: u8 = 10;
    const MIN_WAIT_TIME: i32 = 100;
    const MAX_WAIT_TIME: i32 = 600;
    const MIN_HOOK_TIME: i32 = 20;
    const MAX_HOOK_TIME: i32 = 80;
    const MIN_NIBBLE_TIME: i32 = 20;
    const MAX_NIBBLE_TIME: i32 = 40;
    const MAX_DISTANCE_SQUARED: f64 = 1024.0;
    const MAX_LIFE: i32 = 1200;

    pub fn new(
        entity: Entity,
        owner: &Player,
        yaw: f32,
        pitch: f32,
        luck: i32,
        lure_speed: i32,
        hand: Hand,
    ) -> Self {
        let owner_entity = &owner.living_entity.entity;
        let owner_id = owner_entity.entity_id;
        let owner_pos = owner_entity.pos.load();

        let (origin, velocity) = throw_setup(yaw, pitch);
        entity.set_pos(owner_pos.add_raw(origin.x, owner_entity.get_eye_height(), origin.z));
        entity.velocity.store(velocity);
        entity.set_rotation(
            (atan2(velocity.x, velocity.z) * 180.0 / f64::from(std::f32::consts::PI)) as f32,
            (atan2(velocity.y, velocity.horizontal_length()) * 180.0
                / f64::from(std::f32::consts::PI)) as f32,
        );
        entity.update_last_pos();
        // Vanilla `FishingHook.getAddEntityPacket` sends the owner id as spawn data.
        entity.data.store(owner_id, Ordering::Relaxed);

        Self {
            entity,
            owner: ProjectileOwner::new(Some(owner_entity)),
            owner_id,
            hand,
            hooked_entity_id: AtomicI32::new(0),
            state: AtomicCell::new(HookState::Flying),
            life: AtomicI32::new(0),
            wait_countdown: AtomicI32::new(0),
            bite_countdown: AtomicI32::new(0),
            hook_countdown: AtomicI32::new(0),
            fish_angle: AtomicCell::new(0.0),
            open_water: AtomicBool::new(true),
            luck: luck.max(0),
            lure_speed: lure_speed.max(0),
            synchronized_random: Mutex::new(LegacyRand::from_seed(0)),
            reeling: AtomicBool::new(false),
        }
    }

    #[must_use]
    pub fn is_open_water_fishing(&self) -> bool {
        self.open_water.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn hooked_id(&self) -> Option<i32> {
        let id = self.hooked_entity_id.load(Ordering::Relaxed);
        (id != 0).then_some(id)
    }

    pub fn reel_in(&self, player: &Player, rod: &ItemStack, hand: Hand) -> i32 {
        self.try_reel_in(player, rod, hand).unwrap_or(0)
    }

    /// Attempts to reel in this bobber, returning `None` if another reel is already in progress.
    pub(crate) fn try_reel_in(&self, player: &Player, rod: &ItemStack, hand: Hand) -> Option<i32> {
        if self.reeling.swap(true, Ordering::AcqRel) {
            return None;
        }
        let _guard = ReelGuard(&self.reeling);
        Some(self.reel_in_unguarded(player, rod, hand))
    }

    fn reel_in_unguarded(&self, player: &Player, rod: &ItemStack, hand: Hand) -> i32 {
        if self.should_stop_fishing(player) {
            return 0;
        }
        let world = self.entity.world.load();
        let on_ground = self.entity.on_ground.load(Ordering::Relaxed);
        let hooked_id = self.hooked_entity_id.load(Ordering::Relaxed);

        let damage = if hooked_id != 0 {
            if let Some(hooked) = world.get_entity_by_id(hooked_id) {
                match self.reel_in_hooked_entity(&world, player, hooked.as_ref(), hand, on_ground) {
                    CatchOutcome::Cancelled => return 0,
                    CatchOutcome::WorldChanged => {
                        self.discard_for_player(player);
                        return 0;
                    }
                    CatchOutcome::Applied(damage) => damage,
                }
            } else {
                self.set_hooked_entity(None);
                if on_ground {
                    if !self.fire_in_ground(&world, hand) {
                        return 0;
                    }
                    2
                } else {
                    0
                }
            }
        } else if self.bite_countdown.load(Ordering::Relaxed) > 0 {
            match self.reel_in_caught_fish(&world, player, rod, hand, on_ground) {
                CatchOutcome::Cancelled => return 0,
                CatchOutcome::WorldChanged => {
                    self.discard_for_player(player);
                    return 0;
                }
                CatchOutcome::Applied(damage) => damage,
            }
        } else if on_ground {
            if !self.fire_in_ground(&world, hand) {
                return 0;
            }
            2
        } else {
            0
        };

        if damage == 0
            && let Some(event) =
                self.fire_fish_event(&world, None, PlayerFishState::ReelIn, 0, hand)
            && event.cancelled
        {
            return 0;
        }
        self.discard();
        damage
    }

    fn discard_for_player(&self, player: &Player) {
        let _ = player.fishing_bobber.compare_exchange(
            self.entity.entity_id,
            -1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
        self.discard();
    }

    fn fire_in_ground(&self, world: &World, hand: Hand) -> bool {
        self.fire_fish_event(world, None, PlayerFishState::InGround, 0, hand)
            .is_none_or(|event| !event.cancelled)
    }

    fn reel_in_hooked_entity(
        &self,
        world: &Arc<World>,
        player: &Player,
        hooked: &dyn EntityBase,
        hand: Hand,
        on_ground: bool,
    ) -> CatchOutcome {
        if let Some(event) =
            self.fire_fish_event(world, Some(hooked), PlayerFishState::CaughtEntity, 0, hand)
            && event.cancelled
        {
            return CatchOutcome::Cancelled;
        }
        if on_ground && !self.fire_in_ground(world, hand) {
            return CatchOutcome::Cancelled;
        }
        let bobber_world = self.entity.world.load();
        let player_world = player.world();
        if !Arc::ptr_eq(world, &bobber_world) || !Arc::ptr_eq(&bobber_world, &player_world) {
            return CatchOutcome::WorldChanged;
        }
        let hooked_id = self.hooked_entity_id.load(Ordering::Relaxed);
        let Some(hooked) = world.get_entity_by_id(hooked_id) else {
            return CatchOutcome::Applied(if on_ground { 2 } else { 0 });
        };
        if !Arc::ptr_eq(&bobber_world, &hooked.get_entity().world.load()) {
            return CatchOutcome::WorldChanged;
        }
        let delta = player.get_entity().pos.load() - self.entity.pos.load();
        // Vanilla `pullEntity` skips entities whose movement the client owns.
        if !hooked.is_client_authoritative() {
            hooked.get_entity().add_velocity(delta * 0.1);
        }
        if let Some(item) = hooked.get_item_entity() {
            let caught = item
                .get_item_stack()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .item;
            Self::trigger_fished_item(player, caught);
        }
        world.send_entity_status(
            &self.entity,
            EntityStatus::FishingRodReelIn,
            ActorEventID::FishhookHookTime,
        );
        let damage = if hooked.get_entity().entity_type == &EntityType::ITEM {
            3
        } else {
            5
        };
        CatchOutcome::Applied(if on_ground { 2 } else { damage })
    }

    fn trigger_fished_item(player: &Player, item: &Item) {
        player.trigger_advancement(AdvancementTrigger::FishedItem {
            item_id: format!("minecraft:{}", item.registry_key),
        });
    }

    fn reel_in_caught_fish(
        &self,
        world: &Arc<World>,
        player: &Player,
        rod: &ItemStack,
        hand: Hand,
        on_ground: bool,
    ) -> CatchOutcome {
        let bobber_pos = self.entity.pos.load();
        let luck =
            self.luck as f32 + player.living_entity.get_attribute_value(&Attributes::LUCK) as f32;
        let params = LootContextParameters {
            position: Some(bobber_pos),
            tool: Some(rod.clone()),
            this_entity: Some(self),
            world: Some(world.as_ref()),
            luck,
            ..Default::default()
        };
        let handle = world
            .get_loot_table("minecraft:gameplay/fishing")
            .unwrap_or(LootTableHandle::Static(
                &pumpkin_data::loot_table::GAMEPLAY_FISHING,
            ));
        let items = generate_loot_from_handle(&handle, rand::random::<i64>(), &params);

        let mut catches = Vec::with_capacity(items.len());
        for item_stack in items {
            if item_stack.is_empty() {
                continue;
            }
            let item_entity_base = Entity::new(world.clone(), bobber_pos, &EntityType::ITEM);
            let mut exp_to_drop = rand::random_range(1..=6);
            if let Some(event) = self.fire_fish_event(
                world,
                Some(&item_entity_base),
                PlayerFishState::CaughtFish,
                exp_to_drop,
                hand,
            ) {
                if event.cancelled {
                    return CatchOutcome::Cancelled;
                }
                exp_to_drop = event.exp_to_drop;
            }
            catches.push((item_entity_base, item_stack, exp_to_drop));
        }

        if on_ground && !self.fire_in_ground(world, hand) {
            return CatchOutcome::Cancelled;
        }
        let bobber_world = self.entity.world.load();
        let player_world = player.world();
        if !Arc::ptr_eq(world, &bobber_world) || !Arc::ptr_eq(&bobber_world, &player_world) {
            return CatchOutcome::WorldChanged;
        }
        for (_, item_stack, _) in &catches {
            Self::trigger_fished_item(player, item_stack.item);
        }

        let player_pos = player.get_entity().pos.load();
        for (item_entity_base, item_stack, exp_to_drop) in catches {
            let delta = player_pos - bobber_pos;
            let velocity = Vector3::new(
                delta.x * 0.1,
                delta.y * 0.1 + delta.length().sqrt() * 0.08,
                delta.z * 0.1,
            );
            if world.fire_item_spawn_event(&item_entity_base, &item_stack) {
                let item_entity = Arc::new(ItemEntity::new_with_velocity(
                    item_entity_base,
                    item_stack.clone(),
                    velocity,
                    0,
                ));
                world.spawn_entity(item_entity);
            }
            if exp_to_drop > 0 {
                ExperienceOrbEntity::spawn_single(
                    world,
                    player_pos.add_raw(0.0, 0.5, 0.5),
                    exp_to_drop as u32,
                );
            }
            if item_stack.item.has_tag(&tag::Item::MINECRAFT_FISHES) {
                player.increment_stat(
                    StatisticCategory::Custom,
                    CustomStatistic::FishCaught as i32,
                    1,
                );
            }
        }
        CatchOutcome::Applied(if on_ground { 2 } else { 1 })
    }

    pub fn process_tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = self.get_entity();
        entity.tick(caller, server);
        if entity.is_removed() {
            return;
        }
        let world = entity.world.load();
        self.owner.tick(entity);
        let Some(player) = self.owner.get_player(&world) else {
            self.discard();
            return;
        };
        if player.get_entity().world.load().dimension != world.dimension {
            self.discard();
            return;
        }
        if self.should_stop_fishing(&player) {
            return;
        }

        if entity.on_ground.load(Ordering::Relaxed) {
            let life = self.life.fetch_add(1, Ordering::Relaxed) + 1;
            if life >= Self::MAX_LIFE {
                self.discard();
                return;
            }
        } else {
            self.life.store(0, Ordering::Relaxed);
        }

        let block_pos = entity.block_pos.load();
        let (fluid, fluid_state) = world.get_fluid_and_fluid_state(&block_pos);
        let is_water = fluid.matches_type(&Fluid::WATER);
        let liquid_height = if is_water {
            f64::from(world.get_fluid_height(&block_pos, fluid, &fluid_state))
        } else {
            0.0
        };
        let is_in_water = liquid_height > 0.0;

        match self.state.load() {
            HookState::Flying => {
                if self.hooked_entity_id.load(Ordering::Relaxed) != 0 {
                    entity.velocity.store(Vector3::default());
                    self.state.store(HookState::HookedInEntity);
                    return;
                }
                if is_in_water {
                    entity
                        .velocity
                        .store(entity.velocity.load().multiply(0.3, 0.2, 0.3));
                    self.state.store(HookState::Bobbing {
                        out_of_water_time: 0,
                    });
                    return;
                }
                self.check_collision(caller, &world, server);
            }
            HookState::HookedInEntity => {
                self.tick_hooked_entity(&world);
                return;
            }
            HookState::Bobbing { out_of_water_time } => {
                self.tick_bobbing(
                    &world,
                    &block_pos,
                    liquid_height,
                    is_in_water,
                    out_of_water_time,
                );
            }
        }

        if !is_water
            && !entity.on_ground.load(Ordering::Relaxed)
            && self.hooked_entity_id.load(Ordering::Relaxed) == 0
        {
            let mut velocity = entity.velocity.load();
            velocity.y -= Self::GRAVITY;
            entity.velocity.store(velocity);
        }
        entity.move_entity(caller, entity.velocity.load());
        entity.apply_effects_from_blocks(caller);
        update_rotation(entity, false);
        if self.state.load() == HookState::Flying
            && (entity.on_ground.load(Ordering::Relaxed)
                || entity.horizontal_collision.load(Ordering::Relaxed))
        {
            entity.velocity.store(Vector3::default());
        }
        let velocity = entity.velocity.load() * Self::INERTIA;
        entity.velocity.store(velocity);
    }

    fn tick_hooked_entity(&self, world: &World) {
        let Some(hooked_id) = self.hooked_id() else {
            self.state.store(HookState::Flying);
            return;
        };
        let hooked = world.get_entity_by_id(hooked_id);
        if let Some(hooked) = hooked
            && hooked.can_interact_with_level()
            && hooked.get_entity().world.load().dimension == world.dimension
        {
            let mut pos = hooked.get_entity().pos.load();
            pos.y += f64::from(hooked.get_entity().height()) * 0.8;
            self.entity.set_pos(pos);
        } else {
            self.set_hooked_entity(None);
            self.state.store(HookState::Flying);
        }
    }

    fn tick_bobbing(
        &self,
        world: &World,
        block_pos: &BlockPos,
        liquid_height: f64,
        is_in_water: bool,
        out_of_water_time: u8,
    ) {
        let entity = &self.entity;
        let pos = entity.pos.load();
        let mut velocity = entity.velocity.load();
        let mut force = pos.y + velocity.y - f64::from(block_pos.0.y) - liquid_height;
        if force.abs() < 0.01 {
            force += signum(force) * 0.1;
        }
        velocity = Vector3::new(
            velocity.x * 0.9,
            velocity.y - force * f64::from(rand::random::<f32>()) * 0.2,
            velocity.z * 0.9,
        );
        entity.velocity.store(velocity);

        let nibble = self.bite_countdown.load(Ordering::Relaxed);
        let time_until_hooked = self.hook_countdown.load(Ordering::Relaxed);
        if nibble <= 0 && time_until_hooked <= 0 {
            self.open_water.store(true, Ordering::Relaxed);
        } else {
            let open = self.open_water.load(Ordering::Relaxed)
                && out_of_water_time < Self::MAX_OUT_OF_WATER_TIME
                && Self::calculate_open_water(world, block_pos);
            self.open_water.store(open, Ordering::Relaxed);
        }

        let next_out_of_water_time = if is_in_water {
            let time = out_of_water_time.saturating_sub(1);
            if nibble > 0 {
                self.reseed_synchronized_random(world);
                let (first, second) = {
                    let mut random = self
                        .synchronized_random
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    (random.next_f32(), random.next_f32())
                };
                let mut velocity = entity.velocity.load();
                velocity.y -= 0.1 * f64::from(first) * f64::from(second);
                entity.velocity.store(velocity);
            }
            self.catching_fish(world, block_pos);
            time
        } else {
            (out_of_water_time + 1).min(Self::MAX_OUT_OF_WATER_TIME)
        };
        self.state.store(HookState::Bobbing {
            out_of_water_time: next_out_of_water_time,
        });
    }

    fn reseed_synchronized_random(&self, world: &World) {
        let (_, uuid_low) = self.entity.entity_uuid.as_u64_pair();
        let seed = uuid_low ^ world.get_world_age() as u64;
        let mut random = self
            .synchronized_random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *random = LegacyRand::from_seed(seed);
    }

    fn check_collision(&self, caller: &dyn EntityBase, world: &World, server: &Server) {
        let hit = get_hit_result_on_move_vector(
            caller,
            |other| {
                (other.can_be_hit_by_projectile() && self.owner.can_hit(world, other.get_entity()))
                    || (other.get_entity().is_alive()
                        && other.get_entity().entity_type == &EntityType::ITEM)
            },
            ClipBlock::Collider,
        );
        if let Some(hit) = hit {
            hit_target_or_deflect_self(caller, hit, server);
        }
    }

    fn catching_fish(&self, world: &World, block_pos: &BlockPos) {
        let pos = self.get_entity().pos.load();
        let mut fishing_speed = 1;
        let above = block_pos.up();
        if rand::random::<f32>() < 0.25 && world.is_raining_at(&above) {
            fishing_speed += 1;
        }
        if rand::random::<f32>() < 0.5 && !world.can_see_sky(&above) {
            fishing_speed -= 1;
        }

        let nibble = self.bite_countdown.load(Ordering::Relaxed);
        if nibble > 0 {
            self.tick_nibble(world, nibble);
            return;
        }
        let hooked = self.hook_countdown.load(Ordering::Relaxed);
        if hooked > 0 {
            self.tick_approach(world, block_pos, &pos, hooked, fishing_speed);
            return;
        }
        let lured = self.wait_countdown.load(Ordering::Relaxed);
        if lured > 0 {
            self.tick_lure(world, block_pos, &pos, lured, fishing_speed);
        } else {
            let wait =
                rand::random_range(Self::MIN_WAIT_TIME..=Self::MAX_WAIT_TIME) - self.lure_speed;
            self.wait_countdown.store(wait, Ordering::Relaxed);
        }
    }

    fn tick_nibble(&self, world: &World, nibble: i32) {
        let next = nibble - 1;
        self.bite_countdown.store(next, Ordering::Relaxed);
        if next <= 0 {
            self.wait_countdown.store(0, Ordering::Relaxed);
            self.hook_countdown.store(0, Ordering::Relaxed);
            self.entity.set_synced_data(DATA_BITING, false);
            let _ = self.fire_fish_event(world, None, PlayerFishState::FailedAttempt, 0, self.hand);
        }
    }

    fn tick_approach(
        &self,
        world: &World,
        block_pos: &BlockPos,
        pos: &Vector3<f64>,
        hooked: i32,
        fishing_speed: i32,
    ) {
        let remaining = hooked - fishing_speed;
        self.hook_countdown.store(remaining, Ordering::Relaxed);
        if remaining <= 0 {
            self.start_bite(world, pos);
            return;
        }
        let delta = 9.188 * (rand::random::<f64>() - rand::random::<f64>());
        let angle = self.fish_angle.load() + delta as f32;
        self.fish_angle.store(angle);
        let radians = angle * DEG_TO_RAD;
        let angle_sin = sin(radians);
        let angle_cos = cos(radians);
        let fish_x = pos.x + f64::from(angle_sin * remaining as f32 * 0.1);
        let fish_y = f64::from(block_pos.0.y) + 1.0;
        let fish_z = pos.z + f64::from(angle_cos * remaining as f32 * 0.1);
        let splash_pos = BlockPos::floored(fish_x, fish_y - 1.0, fish_z);
        if !Self::is_source_water(world, &splash_pos) {
            return;
        }
        if rand::random::<f32>() < 0.15 {
            world.spawn_particle(
                Vector3::new(fish_x, fish_y - 0.1, fish_z),
                Vector3::new(angle_sin, 0.1, angle_cos),
                0.0,
                1,
                Particle::Bubble,
            );
        }
        let x_movement = angle_sin * 0.04;
        let z_movement = angle_cos * 0.04;
        let particle_pos = Vector3::new(fish_x, fish_y, fish_z);
        world.spawn_particle(
            particle_pos,
            Vector3::new(z_movement, 0.01, -x_movement),
            1.0,
            0,
            Particle::Fishing,
        );
        world.spawn_particle(
            particle_pos,
            Vector3::new(-z_movement, 0.01, x_movement),
            1.0,
            0,
            Particle::Fishing,
        );
    }

    fn start_bite(&self, world: &World, pos: &Vector3<f64>) {
        if let Some(event) = self.fire_fish_event(world, None, PlayerFishState::Bite, 0, self.hand)
            && event.cancelled
        {
            return;
        }
        let entity = self.get_entity();
        let pitch = 1.0f32 + (rand::random::<f32>() - rand::random::<f32>()) * 0.4;
        world.play_sound_fine(
            Sound::EntityFishingBobberSplash,
            SoundCategory::Neutral,
            pos,
            0.25,
            pitch,
        );
        let width = entity.width();
        let count = (1.0f32 + width * 20.0) as i32;
        let particle_pos = Vector3::new(pos.x, pos.y + 0.5, pos.z);
        let particle_offset = Vector3::new(width, 0.0, width);
        world.spawn_particle(particle_pos, particle_offset, 0.2, count, Particle::Bubble);
        world.spawn_particle(particle_pos, particle_offset, 0.2, count, Particle::Fishing);
        self.bite_countdown.store(
            rand::random_range(Self::MIN_NIBBLE_TIME..=Self::MAX_NIBBLE_TIME),
            Ordering::Relaxed,
        );
        entity.set_synced_data(DATA_BITING, true);
        let kick = {
            let mut random = self
                .synchronized_random
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            -0.4f32 * (0.6f32 + random.next_f32() * 0.4f32)
        };
        let mut velocity = entity.velocity.load();
        velocity.y = f64::from(kick);
        entity.velocity.store(velocity);
    }

    fn tick_lure(
        &self,
        world: &World,
        block_pos: &BlockPos,
        pos: &Vector3<f64>,
        lured: i32,
        fishing_speed: i32,
    ) {
        let wait = lured - fishing_speed;
        self.wait_countdown.store(wait, Ordering::Relaxed);
        let mut tease_chance = 0.15f32;
        if wait < 20 {
            tease_chance += (20 - wait) as f32 * 0.05;
        } else if wait < 40 {
            tease_chance += (40 - wait) as f32 * 0.02;
        } else if wait < 60 {
            tease_chance += (60 - wait) as f32 * 0.01;
        }
        if rand::random::<f32>() < tease_chance {
            let angle = rand::random::<f32>() * 360.0;
            let distance = rand::random::<f32>() * 35.0f32 + 25.0f32;
            let radians = angle * DEG_TO_RAD;
            let fish_x = pos.x + f64::from(sin(radians) * distance) * 0.1;
            let fish_y = f64::from(block_pos.0.y) + 1.0;
            let fish_z = pos.z + f64::from(cos(radians) * distance) * 0.1;
            let splash_pos = BlockPos::floored(fish_x, fish_y - 1.0, fish_z);
            if Self::is_source_water(world, &splash_pos) {
                world.spawn_particle(
                    Vector3::new(fish_x, fish_y, fish_z),
                    Vector3::new(0.1, 0.0, 0.1),
                    0.0,
                    2 + rand::random_range(0..2),
                    Particle::Splash,
                );
            }
        }
        if wait <= 0 {
            self.fish_angle.store(rand::random::<f32>() * 360.0);
            self.hook_countdown.store(
                rand::random_range(Self::MIN_HOOK_TIME..=Self::MAX_HOOK_TIME),
                Ordering::Relaxed,
            );
        }
    }

    fn calculate_open_water(world: &World, block_pos: &BlockPos) -> bool {
        let mut previous_layer = OpenWaterType::Invalid;
        for y in -1..=2 {
            let layer = Self::get_open_water_type_for_area(
                world,
                block_pos.offset(Vector3::new(-2, y, -2)),
                block_pos.offset(Vector3::new(2, y, 2)),
            );
            match layer {
                OpenWaterType::AboveWater => {
                    if previous_layer == OpenWaterType::Invalid {
                        return false;
                    }
                }
                OpenWaterType::InsideWater => {
                    if previous_layer == OpenWaterType::AboveWater {
                        return false;
                    }
                }
                OpenWaterType::Invalid => return false,
            }
            previous_layer = layer;
        }
        true
    }

    fn get_open_water_type_for_area(world: &World, from: BlockPos, to: BlockPos) -> OpenWaterType {
        let mut layer: Option<OpenWaterType> = None;
        for pos in BlockPos::between_closed(from, to) {
            let current = Self::get_open_water_type_for_block(world, &pos);
            layer = Some(match layer {
                None => current,
                Some(previous) if previous == current => previous,
                Some(_) => OpenWaterType::Invalid,
            });
        }
        layer.unwrap_or(OpenWaterType::Invalid)
    }

    fn is_source_water(world: &World, pos: &BlockPos) -> bool {
        let (fluid, state) = world.get_fluid_and_fluid_state(pos);
        fluid.matches_type(&Fluid::WATER) && state.is_source
    }

    fn get_open_water_type_for_block(world: &World, pos: &BlockPos) -> OpenWaterType {
        let (block, state) = world.get_block_and_state(pos);
        if !state.is_air() && block != &Block::LILY_PAD {
            if Self::is_source_water(world, pos)
                && state.get_block_collision_shapes_at(pos).next().is_none()
            {
                return OpenWaterType::InsideWater;
            }
            return OpenWaterType::Invalid;
        }
        OpenWaterType::AboveWater
    }

    fn should_stop_fishing(&self, player: &Player) -> bool {
        if player.can_interact_with_level() {
            let inventory = player.inventory();
            let main_hand_rod = inventory.held_item().item.id == Item::FISHING_ROD.id;
            let off_hand_rod =
                inventory.get_stack_in_hand(Hand::Left).item.id == Item::FISHING_ROD.id;
            if (main_hand_rod || off_hand_rod)
                && self
                    .entity
                    .pos
                    .load()
                    .squared_distance_to_vec(&player.get_entity().pos.load())
                    <= Self::MAX_DISTANCE_SQUARED
            {
                return false;
            }
        }
        self.discard();
        true
    }

    fn discard(&self) {
        self.clear_owner_bobber();
        self.entity.remove();
    }

    fn clear_owner_bobber(&self) {
        let world = self.entity.world.load();
        if let Some(player) = self.owner.get_player(&world) {
            let _ = player.fishing_bobber.compare_exchange(
                self.entity.entity_id,
                -1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }

    fn fire_fish_event(
        &self,
        world: &World,
        caught: Option<&dyn EntityBase>,
        state: PlayerFishState,
        exp_to_drop: i32,
        hand: Hand,
    ) -> Option<PlayerFishEvent> {
        let player = self.owner.get_player(world)?;
        let server = world.server.upgrade()?;
        let (caught_uuid, caught_type) = caught.map_or((None, String::new()), |entity| {
            let caught = entity.get_entity();
            (
                Some(caught.entity_uuid),
                caught.entity_type.registry_key().to_string(),
            )
        });
        let event = PlayerFishEvent::new(
            player,
            caught_uuid,
            self.entity.entity_uuid,
            caught_type,
            state,
            hand,
            exp_to_drop,
        );
        Some(server.plugin_manager.fire_blocking(&server, event))
    }

    fn set_hooked_entity(&self, hooked: Option<&Entity>) {
        let id = hooked.map_or(0, |entity| entity.entity_id);
        self.hooked_entity_id.store(id, Ordering::Relaxed);
        self.entity
            .set_synced_data(HOOKED_ENTITY, if id == 0 { 0 } else { id + 1 });
    }
}

impl EntityBase for FishingBobberEntity {
    fn should_bounce_on_world_border(&self) -> bool {
        true
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.owner)
    }

    fn entity_bedrock_spawn_metadata(
        &self,
    ) -> Option<pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList> {
        let mut meta =
            pumpkin_protocol::bedrock::client::set_actor_data::SyncedActorDataList::new();
        meta.set(
            pumpkin_protocol::bedrock::client::set_actor_data::entity_data_key::OWNER,
            pumpkin_protocol::bedrock::client::set_actor_data::MetadataValue::Int64(i64::from(
                self.owner_id,
            )),
        );
        Some(meta)
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn can_use_portal(&self) -> bool {
        false
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn on_remove(&self, _reason: RemovalReason) {
        self.clear_owner_bobber();
    }

    fn on_hit(&self, hit: ProjectileHit) {
        match hit {
            ProjectileHit::Entity { entity, .. } => {
                self.set_hooked_entity(Some(entity.get_entity()));
            }
            ProjectileHit::Block { hit_pos, .. } => {
                let distance = (hit_pos - self.entity.pos.load()).length();
                let velocity = self.entity.velocity.load().normalize() * distance;
                self.entity.velocity.store(velocity);
            }
        }
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        self.process_tick(caller, server);
    }
}

/// Vanilla `FishingHook(Player, Level, int, int)`: throw origin offset and launch velocity.
fn throw_setup(yaw: f32, pitch: f32) -> (Vector3<f64>, Vector3<f64>) {
    let y_angle = -yaw * DEG_TO_RAD - std::f32::consts::PI;
    let y_sin = sin(y_angle);
    let y_cos = cos(y_angle);
    let x_angle = -pitch * DEG_TO_RAD;
    let x_cos = -cos(x_angle);
    let x_sin = sin(x_angle);

    let origin = Vector3::new(-f64::from(y_sin) * 0.3, 0.0, -f64::from(y_cos) * 0.3);

    let mut movement = Vector3::new(
        f64::from(-y_sin),
        f64::from((-(x_sin / x_cos)).clamp(-5.0, 5.0)),
        f64::from(-y_cos),
    );
    let scale = 0.6 / movement.length();
    let triangle = || 0.5 + 0.010_336_5 * (rand::random::<f64>() - rand::random::<f64>());
    movement = movement.multiply(scale + triangle(), scale + triangle(), scale + triangle());
    (origin, movement)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::{java_sound_recipient, server, world_in_dimension};
    use crate::item::ItemBehaviour;
    use crate::item::items::fishing_rod::FishingRodItem;
    use crate::plugin::api::events::EventPriority;
    use crate::plugin::{BoxFuture, EventRwHandler};
    use pumpkin_data::data_component_impl::{DamageImpl, UseCooldownImpl};
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;

    struct FishEventCallback<F: Fn(&Arc<Server>, &mut PlayerFishEvent) + Send + Sync + 'static>(F);

    impl<F: Fn(&Arc<Server>, &mut PlayerFishEvent) + Send + Sync + 'static>
        EventRwHandler<PlayerFishEvent> for FishEventCallback<F>
    {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerFishEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                (self.0)(server, event);
            })
        }
    }

    struct CaughtFishCanceller;

    impl EventRwHandler<PlayerFishEvent> for CaughtFishCanceller {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerFishEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.state == PlayerFishState::CaughtFish {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn spawn_packet_carries_owner_id() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let entity = Entity::new(
            world.clone(),
            player.position(),
            &EntityType::FISHING_BOBBER,
        );
        let hook = FishingBobberEntity::new(entity, &player, 0.0, 0.0, 0, 0, Hand::Right);
        let owner_id = player.get_entity().entity_id;
        assert_eq!(hook.entity.create_spawn_packet().data.0, owner_id);
        assert_eq!(hook.java_spawn_data().0, owner_id);
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn casting_and_reeling_count_as_one_rod_use() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        player.inventory.set_stack_in_hand(Hand::Right, rod);

        player.set_client_loaded(true);
        let client = player.client.java().ok_or("missing Java client")?;
        let use_rod = |sequence| {
            client.handle_use_item(
                &player,
                &pumpkin_protocol::java::server::play::SUseItem {
                    hand: pumpkin_protocol::VarInt(0),
                    sequence: pumpkin_protocol::VarInt(sequence),
                    yaw: 0.0,
                    pitch: 0.0,
                },
                &server,
            );
        };
        use_rod(1);

        let bobber_id = player.fishing_bobber.load(Ordering::Relaxed);
        assert_ne!(bobber_id, -1);
        let bobber = world
            .get_entity_by_id(bobber_id)
            .ok_or("spawned bobber is missing from the world")?;
        let hook = bobber
            .cast_any()
            .downcast_ref::<FishingBobberEntity>()
            .ok_or("player bobber id does not point to a fishing bobber")?;
        assert_eq!(
            hook.entity.create_spawn_packet().data.0,
            player.get_entity().entity_id
        );
        let uses = || player.get_stat(StatisticCategory::Used, i32::from(Item::FISHING_ROD.id));
        assert_eq!(uses(), 1);
        use_rod(2);
        assert!(hook.entity.is_removed());
        assert_eq!(uses(), 1);
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hooked_cod_awards_fishy_business() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(&player);
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        player.inventory.set_stack_in_hand(Hand::Right, rod.clone());
        let entity = Entity::new(
            world.clone(),
            player.position(),
            &EntityType::FISHING_BOBBER,
        );
        let hook = FishingBobberEntity::new(entity, &player, 0.0, 0.0, 0, 0, Hand::Right);
        let cod = Arc::new(ItemEntity::new(
            Entity::new(world.clone(), player.position(), &EntityType::ITEM),
            ItemStack::new(1, &Item::COD),
        ));
        assert!(world.spawn_entity(cod.clone()));
        hook.set_hooked_entity(Some(cod.get_entity()));
        assert_eq!(hook.reel_in(&player, &rod, Hand::Right), 3);
        assert!(player.has_advancement(pumpkin_data::Advancement::HUSBANDRY_FISHY_BUSINESS));
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn catching_fish_drops_loot_and_clears_owner() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        player.inventory.set_stack_in_hand(Hand::Right, rod.clone());
        let entity = Entity::new(
            world.clone(),
            player.position(),
            &EntityType::FISHING_BOBBER,
        );
        let hook = Arc::new(FishingBobberEntity::new(
            entity,
            &player,
            0.0,
            0.0,
            0,
            0,
            Hand::Right,
        ));
        let hook_id = hook.entity.entity_id;
        let hook_entity: Arc<dyn EntityBase> = hook.clone();
        assert!(world.spawn_entity(hook_entity));
        player.fishing_bobber.store(hook_id, Ordering::Relaxed);
        hook.bite_countdown.store(20, Ordering::Relaxed);

        FishingRodItem.normal_use_with_hand(&Item::FISHING_ROD, &player, 0.0, 0.0, Hand::Right);
        assert!(hook.entity.is_removed());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);
        assert!(
            world
                .entities
                .load()
                .iter()
                .any(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
        );
        let damaged_rod = player.inventory.get_stack_in_hand(Hand::Right);
        assert_eq!(
            damaged_rod
                .get_data_component::<DamageImpl>()
                .map(|damage| damage.damage),
            Some(1)
        );
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    struct InGroundCanceller;

    impl EventRwHandler<PlayerFishEvent> for InGroundCanceller {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerFishEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.state == PlayerFishState::InGround {
                    event.cancelled = true;
                }
            })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_caught_fish_keeps_hook_and_rod() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        player.inventory.set_stack_in_hand(Hand::Right, rod.clone());
        let entity = Entity::new(
            world.clone(),
            player.position(),
            &EntityType::FISHING_BOBBER,
        );
        let hook = Arc::new(FishingBobberEntity::new(
            entity,
            &player,
            0.0,
            0.0,
            0,
            0,
            Hand::Right,
        ));
        let hook_id = hook.entity.entity_id;
        let hook_entity: Arc<dyn EntityBase> = hook.clone();
        assert!(world.spawn_entity(hook_entity));
        player.fishing_bobber.store(hook_id, Ordering::Relaxed);
        hook.bite_countdown.store(20, Ordering::Relaxed);
        server.plugin_manager.register_blocking(
            Arc::new(CaughtFishCanceller),
            EventPriority::Normal,
            None,
        );

        FishingRodItem.normal_use_with_hand(&Item::FISHING_ROD, &player, 0.0, 0.0, Hand::Right);

        assert!(!hook.entity.is_removed());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), hook_id);
        assert!(
            !world
                .entities
                .load()
                .iter()
                .any(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
        );
        assert_eq!(
            player
                .inventory
                .get_stack_in_hand(Hand::Right)
                .get_data_component::<DamageImpl>()
                .map(|damage| damage.damage),
            Some(0)
        );
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_in_ground_keeps_catch_and_bobber() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        player.inventory.set_stack_in_hand(Hand::Right, rod);
        let entity = Entity::new(
            world.clone(),
            player.position(),
            &EntityType::FISHING_BOBBER,
        );
        let hook = Arc::new(FishingBobberEntity::new(
            entity,
            &player,
            0.0,
            0.0,
            0,
            0,
            Hand::Right,
        ));
        let hook_id = hook.entity.entity_id;
        let hook_entity: Arc<dyn EntityBase> = hook.clone();
        assert!(world.spawn_entity(hook_entity));
        player.fishing_bobber.store(hook_id, Ordering::Relaxed);
        hook.bite_countdown.store(20, Ordering::Relaxed);
        hook.entity.on_ground.store(true, Ordering::Relaxed);
        server.plugin_manager.register_blocking(
            Arc::new(InGroundCanceller),
            EventPriority::Normal,
            None,
        );

        FishingRodItem.normal_use_with_hand(&Item::FISHING_ROD, &player, 0.0, 0.0, Hand::Right);

        assert!(!hook.entity.is_removed());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), hook_id);
        assert!(
            !world
                .entities
                .load()
                .iter()
                .any(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
        );
        assert_eq!(
            player
                .inventory
                .get_stack_in_hand(Hand::Right)
                .get_data_component::<DamageImpl>()
                .map(|damage| damage.damage),
            Some(0)
        );
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn overlapping_reel_is_rejected_and_unwind_releases_guard()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        let mut rod = ItemStack::new(1, &Item::FISHING_ROD);
        rod.set_data_component(UseCooldownImpl::new(5.0, None));
        player.inventory.set_stack_in_hand(Hand::Right, rod.clone());

        let hook = Arc::new(FishingBobberEntity::new(
            Entity::new(
                world.clone(),
                player.position(),
                &EntityType::FISHING_BOBBER,
            ),
            &player,
            0.0,
            0.0,
            0,
            0,
            Hand::Right,
        ));
        let hook_id = hook.entity.entity_id;
        assert!(world.spawn_entity(hook.clone()));
        player.fishing_bobber.store(hook_id, Ordering::Relaxed);

        let nested_used = Arc::new(AtomicBool::new(true));
        let listener_nested = nested_used.clone();
        let should_unwind = Arc::new(AtomicBool::new(true));
        let listener_unwind = should_unwind.clone();
        let listener_rod = rod.clone();
        server.plugin_manager.register_blocking(
            Arc::new(FishEventCallback(move |server, event| {
                if event.state == PlayerFishState::ReelIn
                    && listener_unwind.swap(false, Ordering::AcqRel)
                {
                    let used = FishingRodItem.normal_use_with_hand_result(
                        &Item::FISHING_ROD,
                        &event.player,
                        0.0,
                        0.0,
                        Hand::Right,
                    );
                    listener_nested.store(used, Ordering::Relaxed);
                    server.item_registry.on_use_with_rotation(
                        &listener_rod,
                        &event.player,
                        0.0,
                        0.0,
                        Hand::Right,
                    );
                    std::panic::resume_unwind(Box::new("simulated ReelIn listener unwind"));
                }
            })),
            EventPriority::Normal,
            None,
        );

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            FishingRodItem.normal_use_with_hand_result(
                &Item::FISHING_ROD,
                &player,
                0.0,
                0.0,
                Hand::Right,
            )
        }));
        assert!(result.is_err());
        assert!(!nested_used.load(Ordering::Relaxed));
        assert!(!player.is_on_cooldown(Item::FISHING_ROD.registry_key));
        assert!(!hook.entity.is_removed());

        let used = FishingRodItem.normal_use_with_hand_result(
            &Item::FISHING_ROD,
            &player,
            0.0,
            0.0,
            Hand::Right,
        );
        assert!(used);
        assert!(hook.entity.is_removed());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);
        player.remove().await;
        server.shutdown().await;
        Ok(())
    }

    fn new_test_hook(world: &Arc<World>, player: &Player) -> Arc<FishingBobberEntity> {
        Arc::new(FishingBobberEntity::new(
            Entity::new(
                world.clone(),
                player.position(),
                &EntityType::FISHING_BOBBER,
            ),
            player,
            0.0,
            0.0,
            0,
            0,
            Hand::Right,
        ))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cross_world_catch_skips_effects_while_same_world_move_refreshes_position()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let other_folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let nether = world_in_dimension(&other_folder, Dimension::THE_NETHER);
        assert!(!Arc::ptr_eq(&world, &nether));
        let (player, _peer) = java_sound_recipient(&server, &world, "Fisher")?;
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(&player);
        let rod = ItemStack::new(1, &Item::FISHING_ROD);
        player.inventory.set_stack_in_hand(Hand::Right, rod.clone());

        let move_to_nether = Arc::new(AtomicBool::new(true));
        let listener_nether_flag = move_to_nether.clone();
        let listener_nether = nether.clone();
        server.plugin_manager.register_blocking(
            Arc::new(FishEventCallback(move |_server, event| {
                if matches!(
                    event.state,
                    PlayerFishState::CaughtFish | PlayerFishState::CaughtEntity
                ) {
                    let entity = &event.player.living_entity.entity;
                    if listener_nether_flag.load(Ordering::Relaxed) {
                        entity.world.store(listener_nether.clone());
                    } else {
                        entity.set_pos(Vector3::new(10.0, 64.0, 0.0));
                    }
                }
            })),
            EventPriority::Normal,
            None,
        );

        let origin = Vector3::new(0.0, 64.0, 0.0);
        // 1. CaughtFish across worlds applies no item/XP/damage effects.
        player.living_entity.entity.set_pos(origin);
        let fish_hook = new_test_hook(&world, &player);
        assert!(world.spawn_entity(fish_hook.clone()));
        player
            .fishing_bobber
            .store(fish_hook.entity.entity_id, Ordering::Relaxed);
        fish_hook.bite_countdown.store(20, Ordering::Relaxed);
        assert_eq!(fish_hook.reel_in(&player, &rod, Hand::Right), 0);
        assert!(fish_hook.entity.is_removed());
        assert_eq!(player.fishing_bobber.load(Ordering::Relaxed), -1);
        assert!(!world.entities.load().iter().any(|e| {
            let ty = e.get_entity().entity_type;
            ty == &EntityType::ITEM || ty == &EntityType::EXPERIENCE_ORB
        }));

        // 2. CaughtEntity across worlds applies no velocity pull or advancement.
        player.living_entity.entity.world.store(world.clone());
        player.living_entity.entity.set_pos(origin);
        let cod = Arc::new(ItemEntity::new(
            Entity::new(world.clone(), origin, &EntityType::ITEM),
            ItemStack::new(1, &Item::COD),
        ));
        cod.get_entity().velocity.store(Vector3::default());
        assert!(world.spawn_entity(cod.clone()));
        let entity_hook = new_test_hook(&world, &player);
        entity_hook.set_hooked_entity(Some(cod.get_entity()));
        assert_eq!(entity_hook.reel_in(&player, &rod, Hand::Right), 0);
        assert_eq!(cod.get_entity().velocity.load(), Vector3::default());
        assert!(!player.has_advancement(pumpkin_data::Advancement::HUSBANDRY_FISHY_BUSINESS));

        // 3. Same-world move during CaughtEntity refreshes player position for pull velocity.
        move_to_nether.store(false, Ordering::Relaxed);
        player.living_entity.entity.world.store(world.clone());
        player.living_entity.entity.set_pos(origin);
        let same_world_hook = new_test_hook(&world, &player);
        same_world_hook.entity.set_pos(origin);
        same_world_hook.set_hooked_entity(Some(cod.get_entity()));
        assert_eq!(same_world_hook.reel_in(&player, &rod, Hand::Right), 3);
        assert!((cod.get_entity().velocity.load().x - 1.0).abs() < 1e-6);
        assert!(player.has_advancement(pumpkin_data::Advancement::HUSBANDRY_FISHY_BUSINESS));

        player.remove().await;
        server.shutdown().await;
        Ok(())
    }
}
