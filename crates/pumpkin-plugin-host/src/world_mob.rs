use crate::{HostContext, HostResult, common::Position, uuid::Uuid, world::BlockDirection};
use pumpkin_core::entity::{
    EntityBase,
    ai::{
        goal::{
            escape_danger::EscapeDangerGoal, look_around::RandomLookAroundGoal,
            look_at_entity::LookAtEntityGoal, melee_attack::MeleeAttackGoal, swim::SwimGoal,
            wander_around::WanderAroundGoal,
        },
        pathfinder::{NavigatorGoal, node::PathType},
    },
    mob::{
        Flight, Mob as InternalMob, Steering, creeper::CreeperEntity, cube_mob::CubeMob,
        enderman::EndermanEntity, shulker::ShulkerEntity, slime::SlimeEntity,
        zombie::zombie::ZombieEntity,
    },
    passive::{
        cat::CatEntity, fox::FoxEntity, iron_golem::IronGolemEntity, sheep::SheepEntity,
        tamable::TamableAnimal, villager::VillagerEntity, wolf::WolfEntity,
    },
};
use pumpkin_data::{
    BlockStateId, entity::EntityType as InternalEntityType,
    villager::VillagerProfession as InternalVillagerProfession,
};
use pumpkin_macros::api;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::vector3::Vector3;
use ref_cast::RefCast;
use std::sync::{Arc, Weak, atomic::Ordering};

pub const API_INTERFACE: &str = "world";

pub type Entity = Arc<dyn EntityBase>;
pub type LivingEntity = Arc<dyn EntityBase>;
pub type Mob = Arc<dyn EntityBase>;

/// Runtime hook for attaching a plugin-defined custom AI goal to a mob.
pub trait GoalCallbacks: Send + Sync {
    fn add_custom_goal(self: Arc<Self>, mob: &dyn InternalMob, priority: u8, goal_id: u32);
}

/// Predefined AI goals that can be added to mob entities.
#[api]
#[derive(Clone, Copy)]
pub enum BuiltinAiGoal {
    Swim,
    WanderAround(f32),
    MeleeAttack(f32),
    LookAtPlayer(f32),
    LookAround,
    EscapeDanger(f32),
    AvoidEntity(f32),
    BlazeAttack,
    CreeperIgnite,
    EatGrass,
    ZombieAttack(f32),
}

/// Node and terrain classification types evaluated during mob pathfinding.
#[api]
#[derive(Clone, Copy)]
pub enum PathNodeType {
    Blocked,
    Open,
    Walkable,
    WalkableDoor,
    Trapdoor,
    PowderSnow,
    DangerPowderSnow,
    Fence,
    Lava,
    Water,
    WaterBorder,
    Rail,
    UnpassableRail,
    DangerFire,
    DamageFire,
    DangerOther,
    DamageOther,
    DoorOpen,
    DoorWoodClosed,
    DoorIronClosed,
    Breach,
    Leaves,
    StickyHoney,
    Cocoa,
    DamageCautious,
    DangerTrapdoor,
}

impl From<PathNodeType> for PathType {
    fn from(t: PathNodeType) -> Self {
        match t {
            PathNodeType::Blocked => Self::Blocked,
            PathNodeType::Open => Self::Open,
            PathNodeType::Walkable => Self::Walkable,
            PathNodeType::WalkableDoor => Self::WalkableDoor,
            PathNodeType::Trapdoor => Self::Trapdoor,
            PathNodeType::PowderSnow => Self::PowderSnow,
            PathNodeType::DangerPowderSnow => Self::DangerPowderSnow,
            PathNodeType::Fence => Self::Fence,
            PathNodeType::Lava => Self::Lava,
            PathNodeType::Water => Self::Water,
            PathNodeType::WaterBorder => Self::WaterBorder,
            PathNodeType::Rail => Self::Rail,
            PathNodeType::UnpassableRail => Self::UnpassableRail,
            PathNodeType::DangerFire => Self::DangerFire,
            PathNodeType::DamageFire => Self::DamageFire,
            PathNodeType::DangerOther => Self::DangerOther,
            PathNodeType::DamageOther => Self::DamageOther,
            PathNodeType::DoorOpen => Self::DoorOpen,
            PathNodeType::DoorWoodClosed => Self::DoorWoodClosed,
            PathNodeType::DoorIronClosed => Self::DoorIronClosed,
            PathNodeType::Breach => Self::Breach,
            PathNodeType::Leaves => Self::Leaves,
            PathNodeType::StickyHoney => Self::StickyHoney,
            PathNodeType::Cocoa => Self::Cocoa,
            PathNodeType::DamageCautious => Self::DamageCautious,
            PathNodeType::DangerTrapdoor => Self::DangerTrapdoor,
        }
    }
}

/// Minecraft 16 dye colors.
#[api]
#[derive(Clone, Copy)]
pub enum DyeColor {
    White,
    Orange,
    Magenta,
    LightBlue,
    Yellow,
    Lime,
    Pink,
    Gray,
    LightGray,
    Cyan,
    Purple,
    Blue,
    Brown,
    Green,
    Red,
    Black,
}

impl From<u8> for DyeColor {
    fn from(color: u8) -> Self {
        match color {
            0 => Self::White,
            1 => Self::Orange,
            2 => Self::Magenta,
            3 => Self::LightBlue,
            4 => Self::Yellow,
            5 => Self::Lime,
            6 => Self::Pink,
            7 => Self::Gray,
            8 => Self::LightGray,
            9 => Self::Cyan,
            10 => Self::Purple,
            11 => Self::Blue,
            12 => Self::Brown,
            13 => Self::Green,
            14 => Self::Red,
            _ => Self::Black,
        }
    }
}

impl From<DyeColor> for u8 {
    fn from(color: DyeColor) -> Self {
        match color {
            DyeColor::White => 0,
            DyeColor::Orange => 1,
            DyeColor::Magenta => 2,
            DyeColor::LightBlue => 3,
            DyeColor::Yellow => 4,
            DyeColor::Lime => 5,
            DyeColor::Pink => 6,
            DyeColor::Gray => 7,
            DyeColor::LightGray => 8,
            DyeColor::Cyan => 9,
            DyeColor::Purple => 10,
            DyeColor::Blue => 11,
            DyeColor::Brown => 12,
            DyeColor::Green => 13,
            DyeColor::Red => 14,
            DyeColor::Black => 15,
        }
    }
}

/// Villager profession identifiers.
#[api(mirror = InternalVillagerProfession)]
#[derive(Clone, Copy)]
pub enum VillagerProfession {
    None,
    Armorer,
    Butcher,
    Cartographer,
    Cleric,
    Farmer,
    Fisherman,
    Fletcher,
    Leatherworker,
    Librarian,
    Mason,
    Nitwit,
    Shepherd,
    Toolsmith,
    Weaponsmith,
}

/// Specialized data for sheep entities.
#[api]
#[derive(Clone, Copy)]
pub struct SheepData {
    pub color: DyeColor,
    pub is_sheared: bool,
}

/// Specialized data for wolf entities.
#[api]
#[derive(Clone, Copy)]
pub struct WolfData {
    pub is_tamed: bool,
    pub owner: Option<Uuid>,
    pub is_sitting: bool,
    pub collar_color: DyeColor,
    pub is_angry: bool,
    pub is_begging: bool,
}

/// Specialized data for cat entities.
#[api]
#[derive(Clone, Copy)]
pub struct CatData {
    pub is_tamed: bool,
    pub owner: Option<Uuid>,
    pub is_sitting: bool,
    pub collar_color: DyeColor,
}

/// Specialized data for villager entities.
#[api]
#[derive(Clone, Copy)]
pub struct VillagerData {
    pub profession: VillagerProfession,
    pub level: u8,
    pub experience: u32,
}

/// Specialized data for creeper entities.
#[api]
#[derive(Clone, Copy)]
pub struct CreeperData {
    pub is_powered: bool,
    pub fuse: i32,
    pub is_ignited: bool,
    pub explosion_radius: u8,
}

/// Specialized data for slime and magma cube entities.
#[api]
#[derive(Clone, Copy)]
pub struct SlimeData {
    pub size: i32,
}

/// Specialized data for enderman entities.
#[api]
#[derive(Clone, Copy)]
pub struct EndermanData {
    pub carried_block_state: Option<u16>,
    pub is_screaming: bool,
    pub is_staring: bool,
}

/// Specialized data for iron golem entities.
#[api]
#[derive(Clone, Copy)]
pub struct IronGolemData {
    pub is_player_created: bool,
}

/// Specialized data for fox entities.
#[api]
#[derive(Clone, Copy)]
pub struct FoxData {
    pub is_sitting: bool,
    pub is_sleeping: bool,
    pub is_crouching: bool,
}

/// Specialized data for ageable animal mobs.
#[api]
#[derive(Clone, Copy)]
pub struct AgeableData {
    pub is_baby: bool,
    pub age: i32,
    pub in_love_ticks: i32,
}

/// Specialized data for zombie entities.
#[api]
#[derive(Clone, Copy)]
pub struct ZombieData {
    pub is_baby: bool,
    pub can_break_doors: bool,
}

/// Specialized data for shulker entities.
#[api]
#[derive(Clone, Copy)]
pub struct ShulkerData {
    pub attached_face: BlockDirection,
    pub peek_amount: u8,
    pub color: Option<DyeColor>,
}

/// Tagged variant holding specialized data for specific mob types.
#[api]
#[derive(Clone, Copy)]
pub enum MobData {
    Sheep(SheepData),
    Wolf(WolfData),
    Cat(CatData),
    Villager(VillagerData),
    Creeper(CreeperData),
    Slime(SlimeData),
    Enderman(EndermanData),
    IronGolem(IronGolemData),
    Fox(FoxData),
    Ageable(AgeableData),
    Zombie(ZombieData),
    Shulker(ShulkerData),
    Generic,
}

/// Vertical keys of a flying mob. Each tick it stops falling and climbs or sinks by its movement
/// speed attribute; it sinks only while off the ground.
#[api(since = "0.3.0")]
#[derive(Clone, Copy)]
pub struct MobFlight {
    pub rise: bool,
    pub sink: bool,
}

/// Movement applied to a mob each tick while it is steered.
#[api(since = "0.3.0")]
#[derive(Clone, Copy)]
pub struct MobSteering {
    /// Strafe input, positive to the mob's left.
    pub sideways: f32,
    /// Vertical input, used by swimming and flying movement.
    pub upward: f32,
    /// Forward input, negative to move backwards.
    pub forward: f32,
    /// Multiplies the mob's movement speed attribute.
    pub speed_modifier: f32,
    /// Jumps if the mob stood on the ground or was in water as the tick began.
    pub jump: bool,
    /// Flies the mob instead of letting it fall.
    pub flight: Option<MobFlight>,
    /// Movement and head yaw in degrees.
    pub yaw: f32,
    /// Pitch in degrees.
    pub pitch: f32,
}

impl MobSteering {
    fn is_finite(&self) -> bool {
        [
            self.sideways,
            self.upward,
            self.forward,
            self.speed_modifier,
            self.yaw,
            self.pitch,
        ]
        .iter()
        .all(|value| value.is_finite())
    }
}

impl From<MobSteering> for Steering {
    fn from(steering: MobSteering) -> Self {
        Self {
            sideways: steering.sideways,
            upward: steering.upward,
            forward: steering.forward,
            speed_modifier: steering.speed_modifier,
            jump: steering.jump,
            flight: steering.flight.map(|flight| Flight {
                rise: flight.rise,
                sink: flight.sink,
            }),
            yaw: steering.yaw,
            pitch: steering.pitch,
        }
    }
}

#[repr(transparent)]
#[derive(RefCast)]
pub struct MobHandle(pub Mob);

impl<'a> From<&'a Mob> for &'a MobHandle {
    fn from(mob: &'a Mob) -> Self {
        MobHandle::ref_cast(mob)
    }
}

/// Represents an AI-driven mob entity with goals, targeting, and pathfinding navigation (e.g. zombies, villagers).
#[api(resource, name = "mob", mapped)]
impl MobHandle {
    /// Converts back to the base entity handle.
    #[must_use]
    pub fn as_entity(&self) -> Entity {
        Arc::clone(&self.0)
    }

    /// Converts to the living-entity handle.
    #[must_use]
    pub fn as_living(&self) -> LivingEntity {
        Arc::clone(&self.0)
    }

    pub fn add_ai_goal(&self, priority: u8, goal: BuiltinAiGoal) {
        if let Some(mob) = self.0.get_mob() {
            let mob_entity = mob.get_mob_entity();
            match goal {
                BuiltinAiGoal::Swim => {
                    mob_entity.add_goal(priority, SwimGoal::default());
                }
                BuiltinAiGoal::WanderAround(speed) => {
                    mob_entity.add_goal(priority, WanderAroundGoal::new(f64::from(speed)));
                }
                BuiltinAiGoal::MeleeAttack(speed) => {
                    mob_entity.add_goal(priority, MeleeAttackGoal::new(f64::from(speed), false));
                }
                BuiltinAiGoal::LookAtPlayer(range) => {
                    mob_entity.add_goal(
                        priority,
                        LookAtEntityGoal::new(
                            Weak::<ZombieEntity>::new() as Weak<dyn InternalMob>,
                            &InternalEntityType::PLAYER,
                            range,
                            0.02,
                            false,
                        ),
                    );
                }
                BuiltinAiGoal::LookAround => {
                    mob_entity.add_goal(priority, RandomLookAroundGoal::default());
                }
                BuiltinAiGoal::EscapeDanger(speed) => {
                    mob_entity.add_goal(priority, *EscapeDangerGoal::new(f64::from(speed)));
                }
                _ => {}
            }
        }
    }

    pub fn add_custom_ai_goal(
        &self,
        ctx: &HostContext<'_>,
        priority: u8,
        goal_id: u32,
    ) -> HostResult<()> {
        let callbacks = ctx
            .goal_callbacks
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or("Plugin not active")?;
        if let Some(mob) = self.0.get_mob() {
            callbacks.add_custom_goal(mob, priority, goal_id);
        }
        Ok(())
    }

    #[api(blocking)]
    pub fn clear_ai_goals(&self) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity().clear_ai_goals(mob);
        }
    }

    pub fn set_ai_disabled(&self, disabled: bool) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity().set_no_ai(disabled);
        }
    }

    #[must_use]
    pub fn is_ai_disabled(&self) -> bool {
        self.0
            .get_mob()
            .is_none_or(|mob| mob.get_mob_entity().is_no_ai())
    }

    pub fn set_target(&self, target: Option<Entity>) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity().set_target(target);
        }
    }

    #[must_use]
    pub fn get_target(&self) -> Option<Entity> {
        self.0
            .get_mob()
            .and_then(|mob| mob.get_mob_entity().get_target())
    }

    #[must_use]
    pub fn navigate_to_pos(&self, pos: Position, speed: f64) -> bool {
        self.0.get_mob().is_some_and(|mob| {
            let mob_pos = self.0.get_entity().pos.load();
            let dest = Vector3::from(pos);
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_progress(NavigatorGoal::new(mob_pos, dest, speed));
            true
        })
    }

    #[must_use]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn navigate_to_entity(&self, target: Entity, speed: f64) -> bool {
        self.0.get_mob().is_some_and(|mob| {
            let mob_pos = self.0.get_entity().pos.load();
            let target_pos = target.get_entity().pos.load();
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_progress(NavigatorGoal::new(mob_pos, target_pos, speed));
            mob.get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at_entity(mob, &target);
            true
        })
    }

    pub fn stop_navigation(&self) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .stop();
        }
    }

    #[must_use]
    pub fn is_navigating(&self) -> bool {
        self.0.get_mob().is_some_and(|mob| {
            !mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_idle()
        })
    }

    #[must_use]
    pub fn has_reached_destination(&self) -> bool {
        self.0.get_mob().is_none_or(|mob| {
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_idle()
        })
    }

    pub fn set_navigation_speed(&self, speed: f64) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_speed(speed);
        }
    }

    #[must_use]
    pub fn can_reach(&self, pos: Position, max_distance: f32) -> bool {
        self.0.get_mob().is_some_and(|mob| {
            let living = &mob.get_mob_entity().living_entity;
            let dest = Vector3::from(pos);
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .can_reach_within(living, dest, max_distance)
        })
    }

    pub fn set_pathfinding_malus(&self, node_type: PathNodeType, malus: f32) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .set_pathfinding_malus(node_type.into(), malus);
        }
    }

    #[must_use]
    pub fn get_pathfinding_malus(&self, node_type: PathNodeType) -> f32 {
        self.0.get_mob().map_or(0.0, |mob| {
            mob.get_mob_entity()
                .navigator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_pathfinding_malus(node_type.into())
        })
    }

    pub fn look_at(&self, pos: Position) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at(mob, pos.0, pos.1, pos.2);
        }
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "the WIT signature takes ownership"
    )]
    pub fn look_at_entity(&self, target: Entity) {
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity()
                .look_control
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .look_at_entity(mob, &target);
        }
    }

    /// Drives the mob every tick in place of its move and look controls, as a rider would.
    /// `none` hands movement back to its AI. It stays until cleared, even after the plugin unloads.
    /// Paused while the AI is off or a riding player controls the mob. A mob that swims or flies its
    /// own way, such as a squid, may ignore the movement input.
    /// Ignored when a value is not finite.
    #[api(since = "0.3.0")]
    pub fn set_steering(&self, steering: Option<MobSteering>) {
        if steering.is_some_and(|steering| !steering.is_finite()) {
            return;
        }
        if let Some(mob) = self.0.get_mob() {
            mob.get_mob_entity()
                .requested_steering
                .store(steering.map(Into::into));
        }
    }

    /// Whether the mob stood on the ground when its steering was last applied. Steering counts
    /// a mob as grounded for the rest of its tick, so `is-on-ground` can't tell meanwhile.
    #[api(since = "0.3.0")]
    #[must_use]
    pub fn steered_on_ground(&self) -> bool {
        self.0.get_mob().is_some_and(|mob| {
            mob.get_mob_entity()
                .steered_on_ground
                .load(Ordering::Relaxed)
        })
    }

    /// Returns the specialized mob-specific data for this mob.
    #[allow(clippy::too_many_lines)]
    #[must_use]
    pub fn get_mob_data(&self) -> MobData {
        let any = self.0.cast_any();

        if let Some(sheep) = any.downcast_ref::<SheepEntity>() {
            return MobData::Sheep(SheepData {
                color: DyeColor::from(sheep.get_color()),
                is_sheared: sheep.is_sheared(),
            });
        }

        if let Some(wolf) = any.downcast_ref::<WolfEntity>() {
            return MobData::Wolf(WolfData {
                is_tamed: wolf.is_tame(),
                owner: wolf.get_owner().map(Uuid::from),
                is_sitting: wolf.is_in_sitting_pose(),
                collar_color: DyeColor::from(wolf.get_collar_color()),
                is_angry: false,
                is_begging: false,
            });
        }

        if let Some(cat) = any.downcast_ref::<CatEntity>() {
            return MobData::Cat(CatData {
                is_tamed: cat.is_tame(),
                owner: cat.get_owner().map(Uuid::from),
                is_sitting: cat.is_in_sitting_pose(),
                collar_color: DyeColor::from(cat.get_collar_color()),
            });
        }

        if let Some(villager) = any.downcast_ref::<VillagerEntity>() {
            let data = *villager
                .villager_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prof = InternalVillagerProfession::from_i32(data.profession.0)
                .unwrap_or(InternalVillagerProfession::None);
            return MobData::Villager(VillagerData {
                profession: prof.into(),
                level: (data.level.0).clamp(0, 255) as u8,
                experience: villager.xp.load(Ordering::Relaxed).max(0) as u32,
            });
        }

        if let Some(creeper) = any.downcast_ref::<CreeperEntity>() {
            return MobData::Creeper(CreeperData {
                is_powered: creeper.is_charged(),
                fuse: creeper.get_fuse(),
                is_ignited: creeper.is_ignited(),
                explosion_radius: creeper.get_explosion_radius().clamp(0, 255) as u8,
            });
        }

        if let Some(slime) = any.downcast_ref::<SlimeEntity>() {
            return MobData::Slime(SlimeData {
                size: slime.get_size(),
            });
        }

        if let Some(enderman) = any.downcast_ref::<EndermanEntity>() {
            return MobData::Enderman(EndermanData {
                carried_block_state: enderman.get_carried_block().map(BlockStateId::as_u16),
                is_screaming: enderman.is_creepy(),
                is_staring: enderman.is_creepy(),
            });
        }

        if let Some(iron_golem) = any.downcast_ref::<IronGolemEntity>() {
            return MobData::IronGolem(IronGolemData {
                is_player_created: iron_golem.is_player_created(),
            });
        }

        if let Some(fox) = any.downcast_ref::<FoxEntity>() {
            return MobData::Fox(FoxData {
                is_sitting: fox.is_sitting(),
                is_sleeping: fox.is_sleeping(),
                is_crouching: fox.is_crouching(),
            });
        }

        if let Some(shulker) = any.downcast_ref::<ShulkerEntity>() {
            return MobData::Shulker(ShulkerData {
                attached_face: shulker.get_attach_face().into(),
                peek_amount: shulker.get_raw_peek(),
                color: shulker.get_color().map(DyeColor::from),
            });
        }

        if let Some(zombie) = any.downcast_ref::<ZombieEntity>() {
            return MobData::Zombie(ZombieData {
                is_baby: zombie.is_baby(),
                can_break_doors: zombie.can_break_doors(),
            });
        }

        if let Some(living) = self.0.get_living_entity() {
            let age = living.entity.age.load(Ordering::Relaxed);
            return MobData::Ageable(AgeableData {
                is_baby: age < 0,
                age,
                in_love_ticks: 0,
            });
        }

        MobData::Generic
    }

    /// Sets the specialized mob-specific data for this mob.
    /// Returns false if the provided data variant is incompatible with this mob.
    #[allow(clippy::too_many_lines)]
    #[must_use]
    pub fn set_mob_data(&self, data: MobData) -> bool {
        let any = self.0.cast_any();

        match data {
            MobData::Sheep(sheep_data) => {
                if let Some(sheep) = any.downcast_ref::<SheepEntity>() {
                    sheep.set_color(sheep_data.color.into());
                    sheep.set_sheared(sheep_data.is_sheared);
                    return true;
                }
            }
            MobData::Wolf(wolf_data) => {
                if let Some(wolf) = any.downcast_ref::<WolfEntity>() {
                    wolf.set_tame(wolf_data.is_tamed);
                    wolf.set_owner(wolf_data.owner.map(Into::into));
                    wolf.set_ordered_to_sit(wolf_data.is_sitting);
                    wolf.set_in_sitting_pose(wolf_data.is_sitting);
                    wolf.set_collar_color(wolf_data.collar_color.into());
                    return true;
                }
            }
            MobData::Cat(cat_data) => {
                if let Some(cat) = any.downcast_ref::<CatEntity>() {
                    cat.set_tame(cat_data.is_tamed);
                    cat.set_owner(cat_data.owner.map(Into::into));
                    cat.set_ordered_to_sit(cat_data.is_sitting);
                    cat.set_in_sitting_pose(cat_data.is_sitting);
                    cat.set_collar_color(cat_data.collar_color.into());
                    return true;
                }
            }
            MobData::Villager(villager_data) => {
                if let Some(villager) = any.downcast_ref::<VillagerEntity>() {
                    let mut vdata = villager
                        .villager_data
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let prof: InternalVillagerProfession = villager_data.profession.into();
                    vdata.profession = VarInt(prof as i32);
                    vdata.level = VarInt(i32::from(villager_data.level));
                    drop(vdata);
                    villager
                        .xp
                        .store(villager_data.experience as i32, Ordering::Relaxed);
                    return true;
                }
            }
            MobData::Creeper(creeper_data) => {
                if let Some(creeper) = any.downcast_ref::<CreeperEntity>() {
                    creeper.set_charged(creeper_data.is_powered);
                    creeper.set_fuse(creeper_data.fuse);
                    creeper.set_ignited(creeper_data.is_ignited);
                    creeper.set_explosion_radius(i32::from(creeper_data.explosion_radius));
                    return true;
                }
            }
            MobData::Slime(slime_data) => {
                if let Some(slime) = any.downcast_ref::<SlimeEntity>() {
                    slime.set_size(slime_data.size, false);
                    return true;
                }
            }
            MobData::Enderman(enderman_data) => {
                if let Some(enderman) = any.downcast_ref::<EndermanEntity>() {
                    enderman.set_carried_block(
                        enderman_data
                            .carried_block_state
                            .and_then(BlockStateId::new),
                    );
                    enderman.set_creepy(enderman_data.is_screaming || enderman_data.is_staring);
                    return true;
                }
            }
            MobData::IronGolem(iron_golem_data) => {
                if let Some(iron_golem) = any.downcast_ref::<IronGolemEntity>() {
                    iron_golem.set_player_created(iron_golem_data.is_player_created);
                    return true;
                }
            }
            MobData::Fox(fox_data) => {
                if let Some(fox) = any.downcast_ref::<FoxEntity>() {
                    fox.set_sitting(fox_data.is_sitting);
                    fox.set_sleeping(fox_data.is_sleeping);
                    fox.set_crouching(fox_data.is_crouching);
                    return true;
                }
            }
            MobData::Shulker(shulker_data) => {
                if let Some(shulker) = any.downcast_ref::<ShulkerEntity>() {
                    shulker.set_attach_face(shulker_data.attached_face.into());
                    shulker.set_raw_peek(shulker_data.peek_amount);
                    shulker.set_color(shulker_data.color.map(u8::from));
                    return true;
                }
            }
            MobData::Zombie(zombie_data) => {
                if let Some(zombie) = any.downcast_ref::<ZombieEntity>() {
                    zombie.set_baby(zombie_data.is_baby);
                    zombie.set_can_break_doors(zombie_data.can_break_doors);
                    return true;
                }
            }
            MobData::Ageable(ageable_data) => {
                if let Some(living) = self.0.get_living_entity() {
                    let age = if ageable_data.is_baby && ageable_data.age >= 0 {
                        -24000
                    } else {
                        ageable_data.age
                    };
                    living.entity.age.store(age, Ordering::Relaxed);
                    return true;
                }
            }
            MobData::Generic => return true,
        }

        false
    }

    /// Sets the number of freeze ticks on this entity (0 to 140).
    pub fn set_freeze_ticks(&self, ticks: i32) {
        self.0.get_entity().set_frozen_ticks(ticks);
    }

    /// Returns the number of freeze ticks currently on this entity.
    #[must_use]
    pub fn get_freeze_ticks(&self) -> i32 {
        self.0.get_entity().get_frozen_ticks()
    }
}
