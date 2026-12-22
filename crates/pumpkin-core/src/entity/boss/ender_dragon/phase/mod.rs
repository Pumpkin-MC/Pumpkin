use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
    atomic::{AtomicI32, Ordering},
};

use pumpkin_util::math::{cos, position::BlockPos, sin, vector3::Vector3};
use pumpkin_world::chunk::ChunkHeightmapType;

use super::{
    EnderDragonEntity,
    path::{DragonGraph, Flight},
};
use crate::entity::{EntityBase, ai::target_predicate::TargetPredicate, mob::Mob, player::Player};

mod charging;
mod circling;
mod dying;
mod hovering;
mod landing;
mod landing_approach;
mod sit_attacking;
mod sit_breathing;
mod sit_scanning;
mod strafing;
mod taking_off;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum EnderDragonPhase {
    #[default]
    Circling,
    Strafing,
    LandingApproach,
    Landing,
    TakingOff,
    SitBreathing,
    SitScanning,
    SitAttacking,
    Charging,
    Dying,
    Hovering,
}

impl EnderDragonPhase {
    const ALL: [Self; 11] = [
        Self::Circling,
        Self::Strafing,
        Self::LandingApproach,
        Self::Landing,
        Self::TakingOff,
        Self::SitBreathing,
        Self::SitScanning,
        Self::SitAttacking,
        Self::Charging,
        Self::Dying,
        Self::Hovering,
    ];

    #[must_use]
    pub fn from_id(id: i32) -> Self {
        Self::ALL.get(id as usize).copied().unwrap_or_default()
    }

    #[must_use]
    pub const fn network_id(self) -> i32 {
        self as i32
    }

    #[must_use]
    pub const fn is_perching(self) -> bool {
        matches!(
            self,
            Self::SitScanning | Self::SitAttacking | Self::SitBreathing
        )
    }

    #[must_use]
    pub const fn is_sitting(self) -> bool {
        self.is_perching() || matches!(self, Self::Hovering)
    }
}

pub struct PhaseManager {
    phases: [Phase; EnderDragonPhase::ALL.len()],
    pub(super) graph: OnceLock<DragonGraph>,
    attack_target: Mutex<Weak<Player>>,
    flame_count: AtomicI32,
    flame: Mutex<Option<Weak<dyn EntityBase>>>,
}

impl Default for PhaseManager {
    fn default() -> Self {
        Self::new()
    }
}

impl PhaseManager {
    #[must_use]
    pub fn new() -> Self {
        Self {
            phases: EnderDragonPhase::ALL.map(|kind| Phase {
                kind,
                flight: Mutex::default(),
                ticks: AtomicI32::new(0),
            }),
            graph: OnceLock::new(),
            attack_target: Mutex::default(),
            flame_count: AtomicI32::new(0),
            flame: Mutex::default(),
        }
    }

    #[must_use]
    pub const fn get_phase(&self, kind: EnderDragonPhase) -> &Phase {
        &self.phases[kind as usize]
    }
}

pub struct Phase {
    kind: EnderDragonPhase,
    flight: Mutex<Flight>,
    ticks: AtomicI32,
}

impl Phase {
    fn flight(&self) -> MutexGuard<'_, Flight> {
        self.flight.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn begin(&self, dragon: &EnderDragonEntity) {
        self.flight().begin();
        self.ticks.store(0, Ordering::Relaxed);
        match self.kind {
            EnderDragonPhase::SitBreathing => {
                dragon
                    .phase_manager
                    .flame_count
                    .fetch_add(1, Ordering::Relaxed);
            }
            EnderDragonPhase::Strafing => {
                *dragon
                    .phase_manager
                    .attack_target
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Weak::new();
            }
            _ => {}
        }
    }

    pub fn end(&self, dragon: &EnderDragonEntity) {
        if self.kind == EnderDragonPhase::SitBreathing {
            let flame = dragon
                .phase_manager
                .flame
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(cloud) = flame.and_then(|weak| weak.upgrade()) {
                cloud.get_entity().remove();
            }
        }
    }

    pub fn tick(&self, dragon: &EnderDragonEntity) {
        match self.kind {
            EnderDragonPhase::Circling => self.circle(dragon),
            EnderDragonPhase::Strafing => self.strafe(dragon),
            EnderDragonPhase::LandingApproach => self.approach(dragon),
            EnderDragonPhase::Landing => self.land(dragon),
            EnderDragonPhase::TakingOff => self.take_off(dragon),
            EnderDragonPhase::SitBreathing => self.breathe(dragon),
            EnderDragonPhase::SitScanning => self.scan(dragon),
            EnderDragonPhase::SitAttacking => self.roar(dragon),
            EnderDragonPhase::Charging => self.charge(dragon),
            EnderDragonPhase::Dying => self.die(dragon),
            EnderDragonPhase::Hovering => self.hover(dragon),
        }
    }

    pub fn on_crystal_destroyed(&self, dragon: &EnderDragonEntity, player: Option<&Arc<Player>>) {
        if self.kind == EnderDragonPhase::Circling
            && let Some(player) = player
            && dragon.can_attack(player.as_ref())
        {
            dragon.strafe_player(player);
        }
    }

    #[must_use]
    pub const fn get_fly_speed(&self) -> f32 {
        match self.kind {
            EnderDragonPhase::Charging | EnderDragonPhase::Dying => 3.0,
            EnderDragonPhase::Landing => 1.5,
            EnderDragonPhase::Hovering => 1.0,
            _ => 0.6,
        }
    }

    #[must_use]
    pub fn get_turn_speed(&self, dragon: &EnderDragonEntity) -> f32 {
        let speed = dragon.get_entity().velocity.load().horizontal_length() as f32 + 1.0;
        if self.kind == EnderDragonPhase::Landing {
            speed.min(40.0) / speed
        } else {
            Self::turn_speed(speed)
        }
    }

    fn turn_speed(speed: f32) -> f32 {
        0.7 / speed.min(40.0) / speed
    }

    #[must_use]
    pub fn get_fly_target_location(&self) -> Option<Vector3<f64>> {
        self.flight().target
    }

    fn outside_target_range(&self, dragon: &EnderDragonEntity) -> bool {
        self.get_fly_target_location().is_none_or(|target| {
            !(100.0..=22500.0).contains(
                &dragon
                    .get_entity()
                    .pos
                    .load()
                    .squared_distance_to_vec(&target),
            )
        })
    }

    fn needs_new_target(&self, dragon: &EnderDragonEntity) -> bool {
        let entity = dragon.get_entity();
        self.outside_target_range(dragon)
            || entity.horizontal_collision.load(Ordering::Relaxed)
            || entity.vertical_collision.load(Ordering::Relaxed)
    }
}

impl EnderDragonEntity {
    fn podium(&self, heightmap: ChunkHeightmapType) -> BlockPos {
        let pos = self.fight_origin().0;
        let height = self
            .get_entity()
            .world
            .load()
            .get_heightmap_height(heightmap, pos.x, pos.z);
        BlockPos::new(pos.x, height + 1, pos.z)
    }

    fn egg(&self) -> BlockPos {
        self.podium(ChunkHeightmapType::MotionBlockingNoLeaves)
    }

    fn nearest_player_to_egg(&self, egg: BlockPos) -> Option<Arc<Player>> {
        let world = self.get_entity().world.load();
        let predicate = TargetPredicate::create_attackable().ignore_visibility();
        world.get_nearest_player(egg.0.to_f64(), f64::INFINITY, |player| {
            predicate.test(&world, Some(self), player.as_ref())
        })
    }

    fn opposite_node(&self, aim: Vector3<f64>) -> usize {
        self.closest_node(Vector3::new(-aim.x * 40.0, 105.0, -aim.z * 40.0))
    }

    fn angle_to(&self, target: Vector3<f64>) -> f32 {
        let entity = self.get_entity();
        let pos = entity.pos.load();
        let aim = Vector3::new(target.x - pos.x, 0.0, target.z - pos.z).normalize();
        let yaw = entity.yaw.load().to_radians();
        let dir = Vector3::new(f64::from(sin(yaw)), 0.0, -f64::from(cos(yaw))).normalize();
        let dot = dir.dot(&aim) as f32;
        (f64::from(dot).acos() * 180.0 / f64::from(std::f32::consts::PI)) as f32 + 0.5
    }

    fn head_look_vector(&self) -> Vector3<f64> {
        let entity = self.get_entity();
        let pitch = match self.current_phase() {
            EnderDragonPhase::Landing | EnderDragonPhase::TakingOff => {
                let dist = self
                    .egg()
                    .to_centered_f64()
                    .squared_distance_to_vec(&entity.pos.load())
                    .sqrt() as f32;
                -6.0 / (dist / 4.0).max(1.0) * 1.5 * 5.0
            }
            phase if phase.is_sitting() => -45.0,
            _ => entity.pitch.load(),
        };
        let yaw = -entity.yaw.load().to_radians();
        let pitch = pitch.to_radians();
        Vector3::new(
            f64::from(sin(yaw) * cos(pitch)),
            -f64::from(sin(pitch)),
            f64::from(cos(yaw) * cos(pitch)),
        )
    }
}
