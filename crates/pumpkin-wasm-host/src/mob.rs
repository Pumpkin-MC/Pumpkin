use super::run_blocking;
use crate::LockIgnorePoison;
use crate::pumpkin::plugin::world::HostMobWithStore;

use std::sync::Arc;
use wasmtime::component::{Accessor, HasSelf, Resource};

use pumpkin_util::math::vector3::Vector3;

use crate::{plugin::WasmPlugin, state::PluginHostState};
use crate::{
    pumpkin::plugin::{
        common::Position,
        uuid::Uuid,
        world::{
            AgeableData as WitAgeableData, BlockDirection as WitBlockDirection,
            CatData as WitCatData, CreeperData as WitCreeperData, DyeColor as WitDyeColor,
            EndermanData as WitEndermanData, Entity, FoxData as WitFoxData, HostMob,
            IronGolemData as WitIronGolemData, LivingEntity as WitLivingEntity, Mob as WitMob,
            MobData as WitMobData, PathNodeType as WitPathNodeType, SheepData as WitSheepData,
            ShulkerData as WitShulkerData, SlimeData as WitSlimeData,
            VillagerData as WitVillagerData, VillagerProfession as WitVillagerProfession,
            WolfData as WitWolfData, ZombieData as WitZombieData,
        },
    },
    uuid::UuidExt,
};
use pumpkin_core::entity::ai::goal::Goal;
use pumpkin_core::entity::mob::Mob as InternalMob;
use pumpkin_core::entity::mob::neutral::NeutralMob;
use pumpkin_core::entity::passive::tamable::TamableAnimal;
use pumpkin_core::server::Server;

#[must_use]
pub const fn from_wit_path_node_type(
    t: WitPathNodeType,
) -> pumpkin_core::entity::ai::pathfinder::node::PathType {
    use pumpkin_core::entity::ai::pathfinder::node::PathType;
    match t {
        WitPathNodeType::Blocked => PathType::Blocked,
        WitPathNodeType::Open => PathType::Open,
        WitPathNodeType::Walkable => PathType::Walkable,
        WitPathNodeType::WalkableDoor => PathType::WalkableDoor,
        WitPathNodeType::Trapdoor => PathType::Trapdoor,
        WitPathNodeType::PowderSnow => PathType::PowderSnow,
        WitPathNodeType::DangerPowderSnow => PathType::DangerPowderSnow,
        WitPathNodeType::Fence => PathType::Fence,
        WitPathNodeType::Lava => PathType::Lava,
        WitPathNodeType::Water => PathType::Water,
        WitPathNodeType::WaterBorder => PathType::WaterBorder,
        WitPathNodeType::Rail => PathType::Rail,
        WitPathNodeType::UnpassableRail => PathType::UnpassableRail,
        WitPathNodeType::DangerFire => PathType::DangerFire,
        WitPathNodeType::DamageFire => PathType::DamageFire,
        WitPathNodeType::DangerOther => PathType::DangerOther,
        WitPathNodeType::DamageOther => PathType::DamageOther,
        WitPathNodeType::DoorOpen => PathType::DoorOpen,
        WitPathNodeType::DoorWoodClosed => PathType::DoorWoodClosed,
        WitPathNodeType::DoorIronClosed => PathType::DoorIronClosed,
        WitPathNodeType::Breach => PathType::Breach,
        WitPathNodeType::Leaves => PathType::Leaves,
        WitPathNodeType::StickyHoney => PathType::StickyHoney,
        WitPathNodeType::Cocoa => PathType::Cocoa,
        WitPathNodeType::DamageCautious => PathType::DamageCautious,
        WitPathNodeType::DangerTrapdoor => PathType::DangerTrapdoor,
        WitPathNodeType::BigMobsCloseToDanger => PathType::BigMobsCloseToDanger,
    }
}

#[must_use]
pub const fn to_wit_dye_color(color: u8) -> WitDyeColor {
    match color {
        0 => WitDyeColor::White,
        1 => WitDyeColor::Orange,
        2 => WitDyeColor::Magenta,
        3 => WitDyeColor::LightBlue,
        4 => WitDyeColor::Yellow,
        5 => WitDyeColor::Lime,
        6 => WitDyeColor::Pink,
        7 => WitDyeColor::Gray,
        8 => WitDyeColor::LightGray,
        9 => WitDyeColor::Cyan,
        10 => WitDyeColor::Purple,
        11 => WitDyeColor::Blue,
        12 => WitDyeColor::Brown,
        13 => WitDyeColor::Green,
        14 => WitDyeColor::Red,
        _ => WitDyeColor::Black,
    }
}

#[must_use]
pub const fn from_wit_dye_color(color: WitDyeColor) -> u8 {
    match color {
        WitDyeColor::White => 0,
        WitDyeColor::Orange => 1,
        WitDyeColor::Magenta => 2,
        WitDyeColor::LightBlue => 3,
        WitDyeColor::Yellow => 4,
        WitDyeColor::Lime => 5,
        WitDyeColor::Pink => 6,
        WitDyeColor::Gray => 7,
        WitDyeColor::LightGray => 8,
        WitDyeColor::Cyan => 9,
        WitDyeColor::Purple => 10,
        WitDyeColor::Blue => 11,
        WitDyeColor::Brown => 12,
        WitDyeColor::Green => 13,
        WitDyeColor::Red => 14,
        WitDyeColor::Black => 15,
    }
}

#[must_use]
pub const fn to_wit_villager_profession(prof_id: i32) -> WitVillagerProfession {
    let prof = match pumpkin_data::villager::VillagerProfession::from_i32(prof_id) {
        Some(p) => p,
        None => pumpkin_data::villager::VillagerProfession::None,
    };
    match prof {
        pumpkin_data::villager::VillagerProfession::None => WitVillagerProfession::None,
        pumpkin_data::villager::VillagerProfession::Armorer => WitVillagerProfession::Armorer,
        pumpkin_data::villager::VillagerProfession::Butcher => WitVillagerProfession::Butcher,
        pumpkin_data::villager::VillagerProfession::Cartographer => {
            WitVillagerProfession::Cartographer
        }
        pumpkin_data::villager::VillagerProfession::Cleric => WitVillagerProfession::Cleric,
        pumpkin_data::villager::VillagerProfession::Farmer => WitVillagerProfession::Farmer,
        pumpkin_data::villager::VillagerProfession::Fisherman => WitVillagerProfession::Fisherman,
        pumpkin_data::villager::VillagerProfession::Fletcher => WitVillagerProfession::Fletcher,
        pumpkin_data::villager::VillagerProfession::Leatherworker => {
            WitVillagerProfession::Leatherworker
        }
        pumpkin_data::villager::VillagerProfession::Librarian => WitVillagerProfession::Librarian,
        pumpkin_data::villager::VillagerProfession::Mason => WitVillagerProfession::Mason,
        pumpkin_data::villager::VillagerProfession::Nitwit => WitVillagerProfession::Nitwit,
        pumpkin_data::villager::VillagerProfession::Shepherd => WitVillagerProfession::Shepherd,
        pumpkin_data::villager::VillagerProfession::Toolsmith => WitVillagerProfession::Toolsmith,
        pumpkin_data::villager::VillagerProfession::Weaponsmith => {
            WitVillagerProfession::Weaponsmith
        }
    }
}

#[must_use]
pub const fn from_wit_villager_profession(
    prof: WitVillagerProfession,
) -> pumpkin_data::villager::VillagerProfession {
    match prof {
        WitVillagerProfession::None => pumpkin_data::villager::VillagerProfession::None,
        WitVillagerProfession::Armorer => pumpkin_data::villager::VillagerProfession::Armorer,
        WitVillagerProfession::Butcher => pumpkin_data::villager::VillagerProfession::Butcher,
        WitVillagerProfession::Cartographer => {
            pumpkin_data::villager::VillagerProfession::Cartographer
        }
        WitVillagerProfession::Cleric => pumpkin_data::villager::VillagerProfession::Cleric,
        WitVillagerProfession::Farmer => pumpkin_data::villager::VillagerProfession::Farmer,
        WitVillagerProfession::Fisherman => pumpkin_data::villager::VillagerProfession::Fisherman,
        WitVillagerProfession::Fletcher => pumpkin_data::villager::VillagerProfession::Fletcher,
        WitVillagerProfession::Leatherworker => {
            pumpkin_data::villager::VillagerProfession::Leatherworker
        }
        WitVillagerProfession::Librarian => pumpkin_data::villager::VillagerProfession::Librarian,
        WitVillagerProfession::Mason => pumpkin_data::villager::VillagerProfession::Mason,
        WitVillagerProfession::Nitwit => pumpkin_data::villager::VillagerProfession::Nitwit,
        WitVillagerProfession::Shepherd => pumpkin_data::villager::VillagerProfession::Shepherd,
        WitVillagerProfession::Toolsmith => pumpkin_data::villager::VillagerProfession::Toolsmith,
        WitVillagerProfession::Weaponsmith => {
            pumpkin_data::villager::VillagerProfession::Weaponsmith
        }
    }
}

#[must_use]
pub const fn to_wit_block_direction(dir: pumpkin_data::BlockDirection) -> WitBlockDirection {
    match dir {
        pumpkin_data::BlockDirection::Down => WitBlockDirection::Down,
        pumpkin_data::BlockDirection::Up => WitBlockDirection::Up,
        pumpkin_data::BlockDirection::North => WitBlockDirection::North,
        pumpkin_data::BlockDirection::South => WitBlockDirection::South,
        pumpkin_data::BlockDirection::West => WitBlockDirection::West,
        pumpkin_data::BlockDirection::East => WitBlockDirection::East,
    }
}

#[must_use]
pub const fn from_wit_block_direction(dir: WitBlockDirection) -> pumpkin_data::BlockDirection {
    match dir {
        WitBlockDirection::Down => pumpkin_data::BlockDirection::Down,
        WitBlockDirection::Up => pumpkin_data::BlockDirection::Up,
        WitBlockDirection::North => pumpkin_data::BlockDirection::North,
        WitBlockDirection::South => pumpkin_data::BlockDirection::South,
        WitBlockDirection::West => pumpkin_data::BlockDirection::West,
        WitBlockDirection::East => pumpkin_data::BlockDirection::East,
    }
}

pub struct CustomWasmGoal {
    pub plugin: Arc<WasmPlugin>,
    pub goal_id: u32,
}

fn current_mob_entity(mob: &dyn InternalMob) -> Option<Arc<dyn pumpkin_core::entity::EntityBase>> {
    let entity = mob.get_entity();
    entity.world.load().get_entity_by_id(entity.entity_id)
}

#[derive(Clone, Copy)]
enum GoalCall {
    CanStart,
    ShouldContinue,
    Start,
    Tick,
    Stop,
}

impl CustomWasmGoal {
    /// The answer of the plugin, or `false` if it failed or the call has none.
    fn invoke(&self, mob: &dyn InternalMob, call: GoalCall) -> bool {
        let Some(entity) = current_mob_entity(mob) else {
            return false;
        };
        let world = entity.get_entity().world.load();
        let Some(server) = world.server.upgrade() else {
            return false;
        };
        let plugin = self.plugin.clone();
        let goal_id = self.goal_id;
        let run = async move {
            let plugin_for_call = Arc::clone(&plugin);
            let result = plugin
                .store
                .call_guest(move |mut guest| {
                    Box::pin(async move {
                        let (server_resource, entity_resource) = guest.with(|mut store| {
                            let server = store.data_mut().server.clone().ok_or_else(|| {
                                wasmtime::Error::msg("Wasm plugin server is not available")
                            })?;
                            let server_resource = store.data_mut().add(server)?;
                            let server_rep = server_resource.rep();
                            let entity_resource = match store.data_mut().add(entity) {
                                Ok(resource) => resource,
                                Err(error) => {
                                    let _ = store.data_mut().resource_table.delete::<Arc<Server>>(
                                        wasmtime::component::Resource::new_own(server_rep),
                                    );
                                    return Err(error);
                                }
                            };
                            Ok::<_, wasmtime::Error>((server_resource, entity_resource))
                        })?;
                        let instance = plugin_for_call.instance::<crate::Plugin>();
                        match call {
                            GoalCall::CanStart => {
                                instance
                                    .call_handle_ai_goal_can_start(
                                        &mut guest,
                                        goal_id,
                                        server_resource,
                                        entity_resource,
                                    )
                                    .await
                            }
                            GoalCall::ShouldContinue => {
                                instance
                                    .call_handle_ai_goal_should_continue(
                                        &mut guest,
                                        goal_id,
                                        server_resource,
                                        entity_resource,
                                    )
                                    .await
                            }
                            GoalCall::Start => instance
                                .call_handle_ai_goal_start(
                                    &mut guest,
                                    goal_id,
                                    server_resource,
                                    entity_resource,
                                )
                                .await
                                .map(|()| false),
                            GoalCall::Tick => instance
                                .call_handle_ai_goal_tick(
                                    &mut guest,
                                    goal_id,
                                    server_resource,
                                    entity_resource,
                                )
                                .await
                                .map(|()| false),
                            GoalCall::Stop => instance
                                .call_handle_ai_goal_stop(
                                    &mut guest,
                                    goal_id,
                                    server_resource,
                                    entity_resource,
                                )
                                .await
                                .map(|()| false),
                        }
                    })
                })
                .await;
            result.unwrap_or_else(|error| {
                tracing::error!(goal_id, %error, "Wasm AI goal callback failed");
                false
            })
        };

        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(|| server.runtime.block_on(run))
        } else {
            server.runtime.block_on(run)
        }
    }
}

impl Goal for CustomWasmGoal {
    fn can_start(&mut self, mob: &dyn InternalMob) -> bool {
        self.invoke(mob, GoalCall::CanStart)
    }

    fn should_continue(&mut self, mob: &dyn InternalMob) -> bool {
        self.invoke(mob, GoalCall::ShouldContinue)
    }

    fn start(&mut self, mob: &dyn InternalMob) {
        self.invoke(mob, GoalCall::Start);
    }

    fn tick(&mut self, mob: &dyn InternalMob) {
        self.invoke(mob, GoalCall::Tick);
    }

    fn stop(&mut self, mob: &dyn InternalMob) {
        self.invoke(mob, GoalCall::Stop);
    }
}

impl HostMob for PluginHostState {
    fn as_entity(&mut self, this: Resource<WitMob>) -> wasmtime::Result<Resource<Entity>> {
        self.add(self.get(&this)?.clone())
    }

    fn as_living(&mut self, this: Resource<WitMob>) -> wasmtime::Result<Resource<WitLivingEntity>> {
        self.add(self.get(&this)?.clone())
    }

    fn add_ai_goal(
        &mut self,
        this: Resource<WitMob>,
        priority: u8,
        goal: crate::pumpkin::plugin::world::BuiltinAiGoal,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            let mob_entity = mob.get_mob_entity();
            match goal {
                crate::pumpkin::plugin::world::BuiltinAiGoal::Swim => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::swim::SwimGoal::default(),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::WanderAround(speed) => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::wander_around::WanderAroundGoal::new(
                            f64::from(speed),
                        ),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::MeleeAttack(speed) => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::melee_attack::MeleeAttackGoal::new(
                            f64::from(speed),
                            false,
                        ),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::LookAtPlayer(range) => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::look_at_entity::LookAtEntityGoal::new(
                            Arc::downgrade(entity),
                            &pumpkin_data::entity::EntityType::PLAYER,
                            range,
                            0.02,
                            false,
                        ),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::LookAround => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::look_around::RandomLookAroundGoal::default(
                        ),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::EscapeDanger(speed) => {
                    mob_entity.add_goal(
                        priority,
                        *pumpkin_core::entity::ai::goal::escape_danger::EscapeDangerGoal::new(
                            f64::from(speed),
                        ),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::AvoidEntity(distance) => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::avoid_entity::AvoidEntityGoal::new(
                            &pumpkin_data::entity::EntityType::PLAYER,
                            f64::from(distance),
                            1.0,
                            1.2,
                        ),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::EatGrass => {
                    mob_entity.add_goal(
                        priority,
                        pumpkin_core::entity::ai::goal::eat_grass::EatGrassGoal::default(),
                    );
                }
                crate::pumpkin::plugin::world::BuiltinAiGoal::ZombieAttack(speed) => {
                    mob_entity.add_goal(
                        priority,
                        *pumpkin_core::entity::ai::goal::zombie_attack::ZombieAttackGoal::new(
                            f64::from(speed),
                            false,
                        ),
                    );
                }
                // TODO: these goals need a `Weak` of the concrete mob, which the host does not have.
                goal @ (crate::pumpkin::plugin::world::BuiltinAiGoal::BlazeAttack
                | crate::pumpkin::plugin::world::BuiltinAiGoal::CreeperIgnite) => {
                    tracing::warn!("Plugins cannot add the AI goal {goal:?} yet");
                }
            }
        }
        Ok(())
    }

    fn add_custom_ai_goal(
        &mut self,
        this: Resource<WitMob>,
        priority: u8,
        goal_id: u32,
    ) -> wasmtime::Result<()> {
        let Some(plugin) = self.plugin.as_ref().and_then(std::sync::Weak::upgrade) else {
            return Err(wasmtime::Error::msg("Plugin not active"));
        };
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            let mob_entity = mob.get_mob_entity();
            mob_entity.add_goal(priority, CustomWasmGoal { plugin, goal_id });
        }
        Ok(())
    }

    fn set_ai_disabled(&mut self, this: Resource<WitMob>, disabled: bool) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().set_no_ai(disabled);
        }
        Ok(())
    }

    fn is_ai_disabled(&mut self, this: Resource<WitMob>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity
            .get_mob()
            .is_none_or(|mob| mob.get_mob_entity().is_no_ai()))
    }

    fn set_target(
        &mut self,
        this: Resource<WitMob>,
        target: Option<Resource<Entity>>,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?.clone();
        let target_entity = target.map(|t| self.take(t)).transpose()?;
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().set_target(target_entity);
        }
        Ok(())
    }

    fn get_target(&mut self, this: Resource<WitMob>) -> wasmtime::Result<Option<Resource<Entity>>> {
        let entity = self.get(&this)?;
        if let Some(target) = entity
            .get_mob()
            .and_then(|mob| mob.get_mob_entity().get_target())
        {
            return Ok(Some(self.add(target)?));
        }
        Ok(None)
    }

    fn navigate_to_pos(
        &mut self,
        this: Resource<WitMob>,
        pos: Position,
        speed: f64,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().is_some_and(|mob| {
            let mob_pos = entity.get_entity().pos.load();
            let dest = Vector3::new(pos.0, pos.1, pos.2);
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .set_progress(pumpkin_core::entity::ai::pathfinder::NavigatorGoal::new(
                    mob_pos, dest, speed,
                ));
            true
        }))
    }

    fn navigate_to_entity(
        &mut self,
        this: Resource<WitMob>,
        target: Resource<Entity>,
        speed: f64,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?.clone();
        let target_entity = self.take(target)?;
        Ok(entity.get_mob().is_some_and(|mob| {
            let mob_pos = entity.get_entity().pos.load();
            let target_pos = target_entity.get_entity().pos.load();
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .set_progress(pumpkin_core::entity::ai::pathfinder::NavigatorGoal::new(
                    mob_pos, target_pos, speed,
                ));
            mob.get_mob_entity()
                .look_control
                .lock_ignore_poison()
                .look_at_entity(mob, &target_entity);
            true
        }))
    }

    fn stop_navigation(&mut self, this: Resource<WitMob>) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity().navigator.lock_ignore_poison().stop();
        }
        Ok(())
    }

    fn is_navigating(&mut self, this: Resource<WitMob>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().is_some_and(|mob| {
            let is_idle = mob
                .get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .is_idle();
            !is_idle
        }))
    }

    fn has_reached_destination(&mut self, this: Resource<WitMob>) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().is_none_or(|mob| {
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .is_idle()
        }))
    }

    fn set_navigation_speed(&mut self, this: Resource<WitMob>, speed: f64) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .set_speed(speed);
        }
        Ok(())
    }

    fn can_reach(
        &mut self,
        this: Resource<WitMob>,
        pos: Position,
        max_distance: f32,
    ) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().is_some_and(|mob| {
            let living = &mob.get_mob_entity().living_entity;
            let dest = Vector3::new(pos.0, pos.1, pos.2);
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .can_reach_within(living, dest, max_distance)
        }))
    }

    fn set_pathfinding_malus(
        &mut self,
        this: Resource<WitMob>,
        node_type: WitPathNodeType,
        malus: f32,
    ) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            let internal_type = from_wit_path_node_type(node_type);
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .set_pathfinding_malus(internal_type, malus);
        }
        Ok(())
    }

    fn get_pathfinding_malus(
        &mut self,
        this: Resource<WitMob>,
        node_type: WitPathNodeType,
    ) -> wasmtime::Result<f32> {
        let entity = self.get(&this)?;
        Ok(entity.get_mob().map_or(0.0, |mob| {
            let internal_type = from_wit_path_node_type(node_type);
            mob.get_mob_entity()
                .navigator
                .lock_ignore_poison()
                .get_pathfinding_malus(internal_type)
        }))
    }

    fn look_at(&mut self, this: Resource<WitMob>, pos: Position) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity()
                .look_control
                .lock_ignore_poison()
                .look_at(mob, pos.0, pos.1, pos.2);
        }
        Ok(())
    }

    fn look_at_entity(
        &mut self,
        this: Resource<WitMob>,
        target: Resource<Entity>,
    ) -> wasmtime::Result<()> {
        let target_entity = self.take(target)?;
        let entity = self.get(&this)?;
        if let Some(mob) = entity.get_mob() {
            mob.get_mob_entity()
                .look_control
                .lock_ignore_poison()
                .look_at_entity(mob, &target_entity);
        }
        Ok(())
    }

    #[allow(clippy::too_many_lines)]
    fn get_mob_data(&mut self, this: Resource<WitMob>) -> wasmtime::Result<WitMobData> {
        let entity = self.get(&this)?;
        let any = entity.cast_any();

        if let Some(sheep) = any.downcast_ref::<pumpkin_core::entity::passive::sheep::SheepEntity>()
        {
            return Ok(WitMobData::Sheep(WitSheepData {
                color: to_wit_dye_color(sheep.get_color()),
                is_sheared: sheep.is_sheared(),
            }));
        }

        if let Some(wolf) = any.downcast_ref::<pumpkin_core::entity::passive::wolf::WolfEntity>() {
            return Ok(WitMobData::Wolf(WitWolfData {
                is_tamed: wolf.is_tame(),
                owner: wolf.get_owner().map(|u| Uuid::to_wit(&u)),
                is_sitting: wolf.is_in_sitting_pose(),
                collar_color: to_wit_dye_color(wolf.get_collar_color()),
                is_angry: wolf.is_angry(),
                // TODO: the server only sends it to clients (`BegGoal`) and cannot read it back.
                is_begging: false,
            }));
        }

        if let Some(cat) = any.downcast_ref::<pumpkin_core::entity::passive::cat::CatEntity>() {
            return Ok(WitMobData::Cat(WitCatData {
                is_tamed: cat.is_tame(),
                owner: cat.get_owner().map(|u| Uuid::to_wit(&u)),
                is_sitting: cat.is_in_sitting_pose(),
                collar_color: to_wit_dye_color(cat.get_collar_color()),
            }));
        }

        if let Some(villager) =
            any.downcast_ref::<pumpkin_core::entity::passive::villager::VillagerEntity>()
        {
            let data = *villager.villager_data.lock_ignore_poison();
            return Ok(WitMobData::Villager(WitVillagerData {
                profession: to_wit_villager_profession(data.profession.0),
                level: (data.level.0).clamp(0, 255) as u8,
                experience: villager
                    .xp
                    .load(std::sync::atomic::Ordering::Relaxed)
                    .max(0) as u32,
            }));
        }

        if let Some(creeper) =
            any.downcast_ref::<pumpkin_core::entity::mob::creeper::CreeperEntity>()
        {
            return Ok(WitMobData::Creeper(WitCreeperData {
                is_powered: creeper.is_charged(),
                fuse: creeper.get_fuse(),
                is_ignited: creeper.is_ignited(),
                explosion_radius: creeper.get_explosion_radius().clamp(0, 255) as u8,
            }));
        }

        if let Some(cube) = entity.get_mob().and_then(InternalMob::as_cube_mob) {
            return Ok(WitMobData::Slime(WitSlimeData {
                size: cube.get_size(),
            }));
        }

        if let Some(enderman) =
            any.downcast_ref::<pumpkin_core::entity::mob::enderman::EndermanEntity>()
        {
            return Ok(WitMobData::Enderman(WitEndermanData {
                carried_block_state: enderman
                    .get_carried_block()
                    .map(pumpkin_data::BlockStateId::as_u16),
                is_screaming: enderman.is_creepy(),
                is_staring: enderman.is_provoked(),
            }));
        }

        if let Some(iron_golem) =
            any.downcast_ref::<pumpkin_core::entity::passive::iron_golem::IronGolemEntity>()
        {
            return Ok(WitMobData::IronGolem(WitIronGolemData {
                is_player_created: iron_golem.is_player_created(),
            }));
        }

        if let Some(fox) = any.downcast_ref::<pumpkin_core::entity::passive::fox::FoxEntity>() {
            return Ok(WitMobData::Fox(WitFoxData {
                is_sitting: fox.is_sitting(),
                is_sleeping: fox.is_sleeping(),
                is_crouching: fox.is_crouching(),
            }));
        }

        if let Some(shulker) =
            any.downcast_ref::<pumpkin_core::entity::mob::shulker::ShulkerEntity>()
        {
            return Ok(WitMobData::Shulker(WitShulkerData {
                attached_face: to_wit_block_direction(shulker.get_attach_face()),
                peek_amount: shulker.get_raw_peek(),
                color: shulker.get_color().map(to_wit_dye_color),
            }));
        }

        if let Some(zombie) = entity.get_mob().and_then(InternalMob::as_zombie) {
            return Ok(WitMobData::Zombie(WitZombieData {
                is_baby: zombie.is_baby(),
                can_break_doors: zombie.can_break_doors(),
            }));
        }

        if let Some(mob) = entity.get_mob()
            && let Some(ageable) = mob.as_ageable()
        {
            return Ok(WitMobData::Ageable(WitAgeableData {
                is_baby: ageable.is_baby(),
                age: ageable.get_age(),
                in_love_ticks: mob
                    .get_mob_entity()
                    .love_ticks
                    .load(std::sync::atomic::Ordering::Relaxed),
            }));
        }

        Ok(WitMobData::Generic)
    }

    #[allow(clippy::too_many_lines)]
    fn set_mob_data(&mut self, this: Resource<WitMob>, data: WitMobData) -> wasmtime::Result<bool> {
        let entity = self.get(&this)?;
        let any = entity.cast_any();

        match data {
            WitMobData::Sheep(sheep_data) => {
                if let Some(sheep) =
                    any.downcast_ref::<pumpkin_core::entity::passive::sheep::SheepEntity>()
                {
                    sheep.set_color(from_wit_dye_color(sheep_data.color));
                    sheep.set_sheared(sheep_data.is_sheared);
                    return Ok(true);
                }
            }
            WitMobData::Wolf(wolf_data) => {
                if let Some(wolf) =
                    any.downcast_ref::<pumpkin_core::entity::passive::wolf::WolfEntity>()
                {
                    wolf.set_tame(wolf_data.is_tamed);
                    wolf.set_owner(wolf_data.owner.map(|u| Uuid::from_wit(&u)));
                    wolf.set_ordered_to_sit(wolf_data.is_sitting);
                    wolf.set_in_sitting_pose(wolf_data.is_sitting);
                    wolf.set_collar_color(from_wit_dye_color(wolf_data.collar_color));
                    if !wolf_data.is_angry {
                        wolf.stop_being_angry();
                    } else if !wolf.is_angry() {
                        wolf.start_persistent_anger_timer();
                    }
                    return Ok(true);
                }
            }
            WitMobData::Cat(cat_data) => {
                if let Some(cat) =
                    any.downcast_ref::<pumpkin_core::entity::passive::cat::CatEntity>()
                {
                    cat.set_tame(cat_data.is_tamed);
                    cat.set_owner(cat_data.owner.map(|u| Uuid::from_wit(&u)));
                    cat.set_ordered_to_sit(cat_data.is_sitting);
                    cat.set_in_sitting_pose(cat_data.is_sitting);
                    cat.set_collar_color(from_wit_dye_color(cat_data.collar_color));
                    return Ok(true);
                }
            }
            WitMobData::Villager(villager_data) => {
                if let Some(villager) =
                    any.downcast_ref::<pumpkin_core::entity::passive::villager::VillagerEntity>()
                {
                    villager.xp.store(
                        villager_data.experience as i32,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    let mut data = *villager.villager_data.lock_ignore_poison();
                    data.profession = pumpkin_protocol::codec::var_int::VarInt(
                        from_wit_villager_profession(villager_data.profession) as i32,
                    );
                    data.level =
                        pumpkin_protocol::codec::var_int::VarInt(i32::from(villager_data.level));
                    villager.set_villager_data(data);
                    return Ok(true);
                }
            }
            WitMobData::Creeper(creeper_data) => {
                if let Some(creeper) =
                    any.downcast_ref::<pumpkin_core::entity::mob::creeper::CreeperEntity>()
                {
                    creeper.set_charged(creeper_data.is_powered);
                    creeper.set_fuse(creeper_data.fuse);
                    creeper.set_ignited(creeper_data.is_ignited);
                    creeper.set_explosion_radius(i32::from(creeper_data.explosion_radius));
                    return Ok(true);
                }
            }
            WitMobData::Slime(slime_data) => {
                if let Some(cube) = entity.get_mob().and_then(InternalMob::as_cube_mob) {
                    cube.set_size(slime_data.size, false);
                    return Ok(true);
                }
            }
            WitMobData::Enderman(enderman_data) => {
                if let Some(enderman) =
                    any.downcast_ref::<pumpkin_core::entity::mob::enderman::EndermanEntity>()
                {
                    enderman.set_carried_block(
                        enderman_data
                            .carried_block_state
                            .and_then(pumpkin_data::BlockStateId::new),
                    );
                    enderman.set_creepy(enderman_data.is_screaming);
                    enderman.set_provoked(enderman_data.is_staring);
                    return Ok(true);
                }
            }
            WitMobData::IronGolem(iron_golem_data) => {
                if let Some(iron_golem) =
                    any.downcast_ref::<pumpkin_core::entity::passive::iron_golem::IronGolemEntity>()
                {
                    iron_golem.set_player_created(iron_golem_data.is_player_created);
                    return Ok(true);
                }
            }
            WitMobData::Fox(fox_data) => {
                if let Some(fox) =
                    any.downcast_ref::<pumpkin_core::entity::passive::fox::FoxEntity>()
                {
                    fox.set_sitting(fox_data.is_sitting);
                    fox.set_sleeping(fox_data.is_sleeping);
                    fox.set_crouching(fox_data.is_crouching);
                    return Ok(true);
                }
            }
            WitMobData::Shulker(shulker_data) => {
                if let Some(shulker) =
                    any.downcast_ref::<pumpkin_core::entity::mob::shulker::ShulkerEntity>()
                {
                    shulker.set_attach_face(from_wit_block_direction(shulker_data.attached_face));
                    shulker.set_raw_peek(shulker_data.peek_amount);
                    shulker.set_color(shulker_data.color.map(from_wit_dye_color));
                    return Ok(true);
                }
            }
            WitMobData::Zombie(zombie_data) => {
                if let Some(mob) = entity.get_mob()
                    && let Some(zombie) = mob.as_zombie()
                {
                    zombie.set_baby(zombie_data.is_baby);
                    zombie.set_can_break_doors(zombie_data.can_break_doors, mob);
                    return Ok(true);
                }
            }
            WitMobData::Ageable(ageable_data) => {
                if let Some(mob) = entity.get_mob()
                    && let Some(ageable) = mob.as_ageable()
                {
                    ageable.set_age(if ageable_data.is_baby && ageable_data.age >= 0 {
                        ageable.get_baby_start_age()
                    } else {
                        ageable_data.age
                    });
                    mob.get_mob_entity().love_ticks.store(
                        ageable_data.in_love_ticks,
                        std::sync::atomic::Ordering::Relaxed,
                    );
                    return Ok(true);
                }
            }
            WitMobData::Generic => return Ok(true),
        }

        Ok(false)
    }

    fn set_freeze_ticks(&mut self, this: Resource<WitMob>, ticks: i32) -> wasmtime::Result<()> {
        let entity = self.get(&this)?;
        entity.get_entity().set_frozen_ticks(ticks);
        Ok(())
    }

    fn get_freeze_ticks(&mut self, this: Resource<WitMob>) -> wasmtime::Result<i32> {
        let entity = self.get(&this)?;
        Ok(entity.get_entity().get_frozen_ticks())
    }

    fn drop(&mut self, rep: Resource<WitMob>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl HostMobWithStore<PluginHostState> for HasSelf<PluginHostState> {
    async fn clear_ai_goals(
        accessor: &Accessor<PluginHostState, Self>,
        this: Resource<WitMob>,
    ) -> wasmtime::Result<()> {
        let entity = accessor.with(|mut host| -> wasmtime::Result<_> {
            let state = host.get();
            let entity = state.get(&this)?.clone();
            Ok(entity)
        })?;
        run_blocking(accessor, move || {
            if let Some(mob) = entity.get_mob() {
                mob.get_mob_entity().clear_ai_goals(mob);
            }
        })
        .await
    }
}
