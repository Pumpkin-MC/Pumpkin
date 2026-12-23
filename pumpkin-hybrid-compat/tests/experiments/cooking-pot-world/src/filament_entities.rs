//! Compiles Filament's declarative server mobs into Pumpkin's entity and goal registries.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use super::filament_projection::{DisplayModel, Projection};
use pumpkin_core::entity::ai::brain::BrainState;
use pumpkin_core::entity::ai::control::flying_move_control::FlyingMoveControl;
use pumpkin_core::entity::ai::goal::{
    Controls, Goal as AiGoal, active_target::ActiveTargetGoal, break_door::BreakDoorGoal,
    look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
    melee_attack::MeleeAttackGoal, revenge::RevengeGoal, tempt::TemptGoal, to_goal_ticks,
    wander_around::WanderAroundGoal,
};
use pumpkin_core::entity::ai::pathfinder::Navigator;
use pumpkin_core::entity::ai::util::land_random_pos;
use pumpkin_core::entity::mob::{Mob, MobEntity};
use pumpkin_core::entity::r#type::{DynamicEntityFactory, install_dynamic_entity_factories};
use pumpkin_core::entity::{Entity, EntityBase};
use pumpkin_core::world::entity_tracker::JavaEntityProjection;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::{
    EntityAttachments, EntityType, MobCategory, install_dynamic_entity_types,
};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_hybrid_compat::Result;
use pumpkin_hybrid_compat::worldgen::TagDefinition;
use pumpkin_hybrid_compat::worldgen::filament_blueprint::FilamentResourcePack;
use pumpkin_hybrid_compat::worldgen::filament_entity::{
    Category, FilamentEntity, FilamentModel, Goal, ModelFormat,
};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::Difficulty;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::version::JavaMinecraftVersion;
use pumpkin_world::chunk::ChunkHeightmapType;
use pumpkin_world::poi::SectionPos;
use rand::RngExt;
use serde::Deserialize;

type EntityJar = (PathBuf, BTreeMap<String, FilamentEntity>);

// Minecraft 26.3 LivingEntity.createLivingAttributes. Mob adds FOLLOW_RANGE with base 16.
const LIVING_ATTRIBUTES: &[Attributes] = &[
    Attributes::MAX_HEALTH,
    Attributes::KNOCKBACK_RESISTANCE,
    Attributes::MOVEMENT_SPEED,
    Attributes::ARMOR,
    Attributes::ARMOR_TOUGHNESS,
    Attributes::MAX_ABSORPTION,
    Attributes::STEP_HEIGHT,
    Attributes::SCALE,
    Attributes::GRAVITY,
    Attributes::SAFE_FALL_DISTANCE,
    Attributes::FALL_DAMAGE_MULTIPLIER,
    Attributes::JUMP_STRENGTH,
    Attributes::ENTITY_INTERACTION_RANGE,
    Attributes::OXYGEN_BONUS,
    Attributes::BURNING_TIME,
    Attributes::EXPLOSION_KNOCKBACK_RESISTANCE,
    Attributes::WATER_MOVEMENT_EFFICIENCY,
    Attributes::MOVEMENT_EFFICIENCY,
    Attributes::ATTACK_KNOCKBACK,
    Attributes::CAMERA_DISTANCE,
    Attributes::WAYPOINT_TRANSMIT_RANGE,
    Attributes::BOUNCINESS,
    Attributes::AIR_DRAG_MODIFIER,
    Attributes::FRICTION_MODIFIER,
    Attributes::NAME_TAG_DISTANCE,
    Attributes::BELOW_NAME_DISTANCE,
];

struct MobOptions {
    goals: Vec<(u8, MobGoal)>,
    ambient_sound_interval: i32,
    burns_in_daylight: bool,
    can_pick_up_loot: bool,
    despawn_in_peaceful: bool,
    invulnerable: bool,
    no_physics: bool,
    can_be_leashed: bool,
    despawn_when_far_away: bool,
    movement: Movement,
}

/// Filament `movement`: the move control and navigation `FilamentMob` installs.
#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct Movement {
    movement_type: MovementType,
    jump_type: JumpType,
    navigation_type: NavigationType,
}

#[derive(Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum MovementType {
    #[default]
    Default,
    /// Vanilla `FlyingMoveControl(mob, maxTurn, hoversInPlace)`.
    Flying {
        #[serde(rename = "maxTurn")]
        max_turn: i32,
        #[serde(rename = "hoversInPlace")]
        hovers_in_place: bool,
    },
}

#[derive(Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum JumpType {
    #[default]
    Default,
}

#[derive(Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum NavigationType {
    #[default]
    Ground,
    Flying,
}

enum MobGoal {
    LookAtPlayer(LookAtPlayer),
    LookAround,
    WaterAvoidingStroll(WaterAvoidingStroll),
    MeleeAttack(MeleeAttack),
    NearestAttackableTarget(NearestAttackableTarget),
    BreakDoor(BreakDoor),
    HurtByTarget(HurtByTarget),
    StrollThroughVillage(i32),
    Tempt(Tempt),
}

/// Filament `break_door_goal`: vanilla `BreakDoorGoal(mob, doorBreakTime, validDifficulties)`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BreakDoor {
    #[serde(default = "default_door_break_time")]
    door_break_time: i32,
    valid_difficulties: Option<Vec<String>>,
}

const fn default_door_break_time() -> i32 {
    240
}

/// Filament `hurt_by_target_goal`. Its `alert_others` lists the types it does not alert;
/// every other Filament mob around is alerted.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HurtByTarget {
    #[serde(default)]
    ignore_from: Vec<String>,
    alert_others: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrollThroughVillageConfig {
    #[serde(default = "default_stroll_interval")]
    interval: i32,
}

const fn default_stroll_interval() -> i32 {
    100
}

/// Filament `tempt_goal`: vanilla `TemptGoal` with Filament's item and tag lists.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tempt {
    #[serde(default = "one")]
    speed_modifier: f32,
    #[serde(default)]
    can_scare: bool,
    #[serde(default)]
    items: Vec<String>,
    #[serde(default)]
    item_tags: Vec<String>,
}

const fn one() -> f32 {
    1.0
}

/// Tempt items of every Filament entity type, read by the goal's plain function predicate.
static TEMPT_ITEMS: std::sync::OnceLock<HashMap<&'static str, (Vec<String>, Vec<String>)>> =
    std::sync::OnceLock::new();

fn tempted_by(mob: &dyn Mob, stack: &pumpkin_data::item_stack::ItemStack) -> bool {
    let Some((items, tags)) = TEMPT_ITEMS
        .get()
        .and_then(|all| all.get(mob.get_entity().entity_type.resource_name))
    else {
        return false;
    };
    let name = stack.item.resource_location();
    items.iter().any(|item| *item == name)
        || tags.iter().any(|tag| {
            pumpkin_data::tag::get_tag_values(pumpkin_data::tag::RegistryKey::Item, tag)
                .is_some_and(|members| members.iter().any(|member| *member == name))
        })
}

/// Vanilla `StrollThroughVillageGoal`: at night, near a village, walks deeper into it.
struct StrollThroughVillageGoal {
    interval: i32,
    wanted: Option<BlockPos>,
}

impl AiGoal for StrollThroughVillageGoal {
    fn can_start(&mut self, mob: &dyn Mob) -> bool {
        let entity = mob.get_entity();
        let world = entity.world.load();
        if entity.has_passengers()
            || world.is_bright_outside()
            || mob.get_random().random_range(0..self.interval) != 0
            || !world.is_close_to_village(&entity.block_pos.load(), 6)
        {
            return false;
        }
        self.wanted = land_random_pos::get_pos_weighted(mob, 15, 7, |pos| {
            -f64::from(world.sections_to_village(SectionPos::of(&pos)))
        })
        .map(|pos| BlockPos::floored_v(pos));
        self.wanted.is_some()
    }

    fn should_continue(&mut self, mob: &dyn Mob) -> bool {
        let steered = mob.get_mob_entity().steered();
        let navigator = steered.navigator();
        self.wanted.is_some() && !navigator.is_done() && navigator.get_target_pos() == self.wanted
    }

    fn tick(&mut self, mob: &dyn Mob) {
        let Some(wanted) = self.wanted else {
            return;
        };
        let entity = mob.get_entity();
        let world = entity.world.load();
        let living = &mob.get_mob_entity().living_entity;
        let position = entity.pos.load();
        let center = wanted.to_centered_f64();
        let target_center = Vector3::new(center.x, f64::from(wanted.0.y), center.z);
        if !mob.get_mob_entity().steered().navigator().is_done()
            || position.squared_distance_to_vec(&center) < 100.0
        {
            return;
        }
        let toward = (position - target_center) * 0.4 + target_center;
        let step = (toward - position).normalize() * 10.0 + position;
        let surface = |x: i32, z: i32| {
            world.get_heightmap_height(ChunkHeightmapType::MotionBlockingNoLeaves, x, z) + 1
        };
        let target = BlockPos::floored_v(step);
        let (x, z) = (target.0.x, target.0.z);
        let steered = mob.get_mob_entity().steered();
        let mut navigator = steered.navigator();
        if !navigator.move_to_coords(
            f64::from(x),
            f64::from(surface(x, z)),
            f64::from(z),
            1.0,
            living,
        ) {
            let pos = entity.block_pos.load();
            let x = pos.0.x - 8 + mob.get_random().random_range(0..16);
            let z = pos.0.z - 8 + mob.get_random().random_range(0..16);
            navigator.move_to_coords(
                f64::from(x),
                f64::from(surface(x, z)),
                f64::from(z),
                1.0,
                living,
            );
        }
    }

    fn controls(&self) -> Controls {
        Controls::MOVE
    }
}

/// Filament `melee_attack_goal`: vanilla `MeleeAttackGoal(mob, speed, followingTargetEvenIfNotSeen)`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct MeleeAttack {
    speed_modifier: f32,
    following_target_even_if_not_seen: bool,
}

impl Default for MeleeAttack {
    fn default() -> Self {
        Self {
            speed_modifier: 1.0,
            following_target_even_if_not_seen: false,
        }
    }
}

/// Filament `nearest_attackable_target_goal`, a target goal on the target selector.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NearestAttackableTarget {
    target: String,
    #[serde(default = "ten")]
    random_interval: i32,
    #[serde(default = "yes")]
    must_see: bool,
    #[serde(default = "yes")]
    must_reach: bool,
    // Filament reads but never uses it in this goal.
    #[serde(default, rename = "speed_modifier")]
    _speed_modifier: f32,
}

const fn ten() -> i32 {
    10
}

const fn yes() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LookAtPlayer {
    target: String,
    #[serde(default)]
    look_distance: f32,
    #[serde(default)]
    probability: f32,
    #[serde(default)]
    only_horizontal: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, default)]
struct WaterAvoidingStroll {
    speed_modifier: f32,
    probability: f32,
}

impl Default for WaterAvoidingStroll {
    fn default() -> Self {
        Self {
            speed_modifier: 1.0,
            probability: 0.001,
        }
    }
}

impl MobGoal {
    fn compile(goal: Goal) -> Result<(u8, Self)> {
        let priority = u8::try_from(goal.priority)
            .map_err(|_| format!("{}: prioridad fuera de rango {}", goal.kind, goal.priority))?;
        let parameters = serde_json::Value::Object(goal.parameters);
        let kind = match goal.kind.as_str() {
            "look_at_mob_goal" => {
                let mut config: LookAtPlayer = serde_json::from_value(parameters)?;
                if !config.target.contains(':') {
                    config.target = format!("minecraft:{}", config.target);
                }
                if !(0.0..=1.0).contains(&config.probability)
                    || !config.look_distance.is_finite()
                    || config.look_distance < 0.0
                {
                    return Err("look_at_mob_goal: objetivo o valores fuera del contrato".into());
                }
                Self::LookAtPlayer(config)
            }
            "random_look_around_goal"
                if parameters.as_object().is_some_and(|map| map.is_empty()) =>
            {
                Self::LookAround
            }
            "water_avoiding_random_stroll_goal" => {
                let config: WaterAvoidingStroll = serde_json::from_value(parameters)?;
                if !config.speed_modifier.is_finite()
                    || config.speed_modifier < 0.0
                    || !(0.0..=1.0).contains(&config.probability)
                {
                    return Err(
                        "water_avoiding_random_stroll_goal: valores fuera del contrato".into(),
                    );
                }
                Self::WaterAvoidingStroll(config)
            }
            "melee_attack_goal" => {
                let config: MeleeAttack = serde_json::from_value(parameters)?;
                if !config.speed_modifier.is_finite() || config.speed_modifier < 0.0 {
                    return Err("melee_attack_goal: valores fuera del contrato".into());
                }
                Self::MeleeAttack(config)
            }
            "nearest_attackable_target_goal" => {
                let mut config: NearestAttackableTarget = serde_json::from_value(parameters)?;
                if !config.target.contains(':') {
                    config.target = format!("minecraft:{}", config.target);
                }
                if config.random_interval < 0 {
                    return Err("nearest_attackable_target_goal: intervalo negativo".into());
                }
                Self::NearestAttackableTarget(config)
            }
            "break_door_goal" => {
                let config: BreakDoor = serde_json::from_value(parameters)?;
                for difficulty in config.valid_difficulties.iter().flatten() {
                    difficulty_named(difficulty)?;
                }
                Self::BreakDoor(config)
            }
            "hurt_by_target_goal" => {
                let config: HurtByTarget = serde_json::from_value(parameters)?;
                if !config.ignore_from.is_empty() {
                    return Err("hurt_by_target_goal: ignore_from fuera del contrato".into());
                }
                Self::HurtByTarget(config)
            }
            "stroll_through_village_goal" => {
                let config: StrollThroughVillageConfig = serde_json::from_value(parameters)?;
                if config.interval < 1 {
                    return Err("stroll_through_village_goal: intervalo fuera de rango".into());
                }
                Self::StrollThroughVillage(config.interval)
            }
            "tempt_goal" => {
                let config: Tempt = serde_json::from_value(parameters)?;
                if !config.speed_modifier.is_finite() || config.speed_modifier < 0.0 {
                    return Err("tempt_goal: valores fuera del contrato".into());
                }
                Self::Tempt(config)
            }
            _ => return Err(format!("meta de Filament no admitida: {}", goal.kind).into()),
        };
        Ok((priority, kind))
    }
}

struct FilamentMob {
    mob: MobEntity,
    options: Arc<MobOptions>,
    projection: Option<Projection>,
}

impl FilamentMob {
    fn spawn(
        entity: Entity,
        options: Arc<MobOptions>,
        projection: Option<Projection>,
    ) -> Arc<dyn EntityBase> {
        entity.invulnerable.store(options.invulnerable, Relaxed);
        entity.no_physics.store(options.no_physics, Relaxed);
        let mut mob = MobEntity::new(entity);
        mob.set_can_pick_up_loot(options.can_pick_up_loot);
        if let MovementType::Flying {
            max_turn,
            hovers_in_place,
        } = options.movement.movement_type
        {
            *mob.move_control
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Box::new(FlyingMoveControl::new(max_turn, hovers_in_place));
        }
        if matches!(options.movement.navigation_type, NavigationType::Flying) {
            *mob.navigator
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Navigator::flying();
        }
        let instance = Arc::new(Self {
            mob,
            options,
            projection,
        });
        for (priority, goal) in &instance.options.goals {
            match goal {
                MobGoal::LookAtPlayer(config) => {
                    let mob: Arc<dyn Mob> = instance.clone();
                    instance.mob.add_goal(
                        *priority,
                        LookAtEntityGoal::new(
                            Arc::downgrade(&mob),
                            EntityType::from_name(&config.target)
                                .expect("Filament target types are checked at load"),
                            config.look_distance,
                            config.probability,
                            config.only_horizontal,
                        ),
                    );
                }
                MobGoal::LookAround => instance
                    .mob
                    .add_goal(*priority, RandomLookAroundGoal::default()),
                MobGoal::MeleeAttack(config) => instance.mob.add_goal(
                    *priority,
                    MeleeAttackGoal::new(
                        f64::from(config.speed_modifier),
                        config.following_target_even_if_not_seen,
                    ),
                ),
                MobGoal::NearestAttackableTarget(config) => {
                    // Checked after registration, so every target type exists by now.
                    let target = EntityType::from_name(&config.target)
                        .expect("Filament target types are checked at load");
                    instance.mob.add_target_goal(
                        *priority,
                        ActiveTargetGoal::new(
                            &instance.mob,
                            target,
                            config.random_interval,
                            config.must_see,
                            config.must_reach,
                            None::<fn(&_, &_) -> bool>,
                        ),
                    );
                }
                MobGoal::BreakDoor(config) => {
                    let valid: Option<Vec<Difficulty>> =
                        config.valid_difficulties.as_ref().map(|names| {
                            names
                                .iter()
                                .map(|name| difficulty_named(name).expect("checked at load"))
                                .collect()
                        });
                    instance.mob.add_goal(
                        *priority,
                        BreakDoorGoal::with_door_break_time(
                            config.door_break_time,
                            Arc::new(move |difficulty| {
                                valid
                                    .as_ref()
                                    .is_none_or(|valid| valid.contains(&difficulty))
                            }),
                        ),
                    );
                }
                MobGoal::HurtByTarget(config) => {
                    let mut goal = RevengeGoal::new(true);
                    if let Some(ignored) =
                        config.alert_others.clone().filter(|list| !list.is_empty())
                    {
                        // shortcut: Filament alerts every mob of its Java class; all Filament
                        // mobs are treated as one class here.
                        goal = goal.alerting_matching(Arc::new(move |other| {
                            let name = other.get_entity().entity_type.resource_name;
                            FILAMENT_IDS.get().is_some_and(|ids| ids.contains(name))
                                && !ignored.iter().any(|id| id == name)
                        }));
                    }
                    instance.mob.add_target_goal(*priority, goal);
                }
                MobGoal::StrollThroughVillage(interval) => instance.mob.add_goal(
                    *priority,
                    StrollThroughVillageGoal {
                        interval: to_goal_ticks(*interval).max(1),
                        wanted: None,
                    },
                ),
                MobGoal::Tempt(config) => instance.mob.add_goal(
                    *priority,
                    TemptGoal::with_predicate(
                        f64::from(config.speed_modifier),
                        tempted_by,
                        config.can_scare,
                    ),
                ),
                MobGoal::WaterAvoidingStroll(config) => instance.mob.add_goal(
                    *priority,
                    WanderAroundGoal::water_avoiding_with_probability(
                        f64::from(config.speed_modifier),
                        config.probability,
                    ),
                ),
            }
        }
        instance
    }
}

impl Mob for FilamentMob {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.mob
    }

    fn burns_in_daylight(&self) -> bool {
        self.options.burns_in_daylight
    }

    fn can_be_leashed(&self) -> bool {
        self.options.can_be_leashed
    }

    fn remove_when_far_away(&self, _distance_sq: f64) -> bool {
        self.options.despawn_when_far_away && !self.get_entity().is_leashed()
    }

    fn can_pick_up_loot(&self, _brain: Option<&BrainState>) -> bool {
        self.options.can_pick_up_loot
    }

    fn mob_read_nbt(&self, _nbt: &NbtCompound) {
        if self.options.invulnerable {
            self.get_entity().invulnerable.store(true, Relaxed);
        }
    }

    fn get_ambient_sound(&self) -> Option<Sound> {
        self.get_entity().entity_type.ambient_sound
    }

    fn get_ambient_sound_interval(&self) -> i32 {
        self.options.ambient_sound_interval
    }

    fn mob_tick(&self, caller: &dyn EntityBase) {
        let entity = caller.get_entity();
        if self.options.despawn_in_peaceful
            && entity.world.load().level_info.load().difficulty == Difficulty::Peaceful
        {
            entity.remove();
        }
    }

    fn post_tick(&self) {
        if let Some(projection) = &self.projection {
            let living = &self.mob.living_entity;
            let hurt = living.was_hurt_recently() || living.death_time.load(Relaxed) > 0;
            projection.advance(self.get_entity(), hurt);
        }
    }

    fn mob_java_projection(&self) -> Option<&dyn JavaEntityProjection> {
        self.projection
            .as_ref()
            .map(|projection| projection as &dyn JavaEntityProjection)
    }

    fn mob_java_spawn_metadata(&self, _version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        // The Java client receives a block display. Mob flags stay in the Rust simulation.
        None
    }
}

/// Resource names of every Filament entity type, for goals that match "any Filament mob".
static FILAMENT_IDS: std::sync::OnceLock<BTreeSet<&'static str>> = std::sync::OnceLock::new();

fn difficulty_named(name: &str) -> Result<Difficulty> {
    Ok(match name {
        "peaceful" => Difficulty::Peaceful,
        "easy" => Difficulty::Easy,
        "normal" => Difficulty::Normal,
        "hard" => Difficulty::Hard,
        _ => return Err(format!("dificultad desconocida {name}").into()),
    })
}

fn category(declaration: Category) -> &'static MobCategory {
    match declaration {
        Category::Monster => &MobCategory::MONSTER,
        Category::Creature => &MobCategory::CREATURE,
        Category::Ambient => &MobCategory::AMBIENT,
        Category::Axolotls => &MobCategory::AXOLOTLS,
        Category::UndergroundWaterCreature => &MobCategory::UNDERGROUND_WATER_CREATURE,
        Category::WaterCreature => &MobCategory::WATER_CREATURE,
        Category::WaterAmbient => &MobCategory::WATER_AMBIENT,
        Category::Misc => &MobCategory::MISC,
    }
}

fn sound(name: Option<&str>) -> Result<Option<Sound>> {
    name.map(|name| {
        let key = name.strip_prefix("minecraft:").unwrap_or(name);
        Sound::from_name(key).ok_or_else(|| format!("sonido de entidad desconocido {name}").into())
    })
    .transpose()
}

fn attributes(overrides: BTreeMap<String, f64>) -> Result<Vec<(Attributes, f64)>> {
    let mut attrs = BTreeMap::new();
    for attr in LIVING_ATTRIBUTES {
        attrs.insert(attr.id, (attr.clone(), attr.default_value));
    }
    attrs.insert(
        Attributes::FOLLOW_RANGE.id,
        (Attributes::FOLLOW_RANGE, 16.0),
    );
    let mut overridden = BTreeSet::new();
    for (key, value) in overrides {
        let qualified;
        let key = if key.contains(':') {
            key.as_str()
        } else {
            qualified = format!("minecraft:{key}");
            &qualified
        };
        let attr = Attributes::ALL
            .iter()
            .find(|attr| attr.name == key)
            .ok_or_else(|| format!("atributo de entidad desconocido {key}"))?;
        if !overridden.insert(attr.id) {
            return Err(format!("atributo de entidad duplicado {key}").into());
        }
        attrs.insert(attr.id, (attr.clone(), value));
    }
    Ok(attrs.into_values().collect())
}

/// The vanilla type clients see, as Polymer's `getPolymerEntityType` returns it: a block display
/// carrying the model, or a living vanilla mob or mannequin shown with its own model.
fn visual_type(declaration: &FilamentEntity) -> Result<&'static EntityType> {
    let visual = EntityType::from_name(&declaration.entity_type).filter(|visual| {
        visual.resource_name.starts_with("minecraft:") || !visual.resource_name.contains(':')
    });
    match visual {
        Some(visual) if visual == &EntityType::BLOCK_DISPLAY => Ok(visual),
        // shortcut: these show the vanilla model; a Filament animation on them is not projected.
        Some(visual)
            if declaration.animation.is_none()
                && (visual.mob || visual == &EntityType::MANNEQUIN) =>
        {
            Ok(visual)
        }
        _ => Err(format!(
            "tipo visible de Filament no admitido {}",
            declaration.entity_type
        )
        .into()),
    }
}

fn compile(declaration: FilamentEntity) -> Result<(EntityType, Arc<MobOptions>)> {
    let properties = declaration.properties;
    if !declaration.behaviour.is_empty()
        || declaration.spawn.is_some()
        || properties.food.is_some()
        || properties.offspring.is_some()
        || !properties.can_use_portal
        || ((properties.category == Category::Monster) != properties.should_despawn_in_peaceful)
    {
        return Err(
            "etiquetas, comportamientos o propiedades de Filament fuera del contrato".into(),
        );
    }

    let attr = attributes(declaration.attributes)?;
    let hurt = sound(properties.sounds.hurt.as_deref())?;
    let death = sound(properties.sounds.death.as_deref())?;
    let ambient = sound(properties.sounds.ambient.as_deref())?;
    let swim = sound(properties.sounds.swim.as_deref())?;
    let splash = sound(properties.sounds.swim_splash.as_deref())?;
    let small_fall = sound(
        properties
            .sounds
            .fall
            .as_ref()
            .and_then(|fall| fall.small.as_deref()),
    )?;
    let big_fall = sound(
        properties
            .sounds
            .fall
            .as_ref()
            .and_then(|fall| fall.big.as_deref()),
    )?;

    let options = Arc::new(MobOptions {
        goals: declaration
            .goals
            .into_iter()
            .map(MobGoal::compile)
            .collect::<Result<_>>()?,
        ambient_sound_interval: i32::try_from(properties.ambient_sound_interval)?,
        burns_in_daylight: properties.is_sun_sensitive,
        can_pick_up_loot: properties.can_pickup_loot,
        despawn_in_peaceful: properties.should_despawn_in_peaceful,
        invulnerable: properties.invulnerable,
        no_physics: properties.no_physics,
        can_be_leashed: properties.can_be_leashed,
        despawn_when_far_away: properties.despawn_when_far_away,
        movement: declaration
            .movement
            .map(|movement| serde_json::from_value(serde_json::Value::Object(movement)))
            .transpose()
            .map_err(|error| format!("movimiento de Filament fuera del contrato: {error}"))?
            .unwrap_or_default(),
    });
    let [_, height] = properties.size;
    let mob_category = category(properties.category);
    // EntityType.Builder.of defaults precede Filament's size and properties.
    let entity_type = EntityType {
        attributes: attr.leak(),
        experience_reward: properties.xp_reward,
        hurt_sound: hurt,
        death_sound: death,
        ambient_sound: ambient,
        swim_sound: swim.or(EntityType::BLOCK_DISPLAY.swim_sound),
        swim_splash_sound: splash.or(EntityType::BLOCK_DISPLAY.swim_splash_sound),
        small_fall_sound: small_fall,
        big_fall_sound: big_fall,
        sound_source: SoundCategory::Neutral,
        mob: true,
        is_enemy: properties.force_enemy,
        saveable: !properties.no_save,
        summonable: !properties.no_summon,
        fire_immune: properties.fire_immune,
        category: mob_category,
        can_spawn_far_from_player: matches!(
            properties.category,
            Category::Creature | Category::Misc
        ),
        client_tracking_range: 5,
        update_interval: 3,
        dimension: properties.size,
        eye_height: height * 0.85,
        attachments: EntityAttachments {
            passenger: Box::leak(Box::new([[0.0, f64::from(height), 0.0]])),
            vehicle: [0.0; 3],
        },
        resource_name: declaration.id.leak(),
        ..EntityType::BLOCK_DISPLAY.clone()
    };
    Ok((entity_type, options))
}

/// Registers the Filament entities. Also returns the entity type tags they join, which
/// Filament appends while vanilla loads `tags/entity_type`.
pub(super) fn install(
    jars: Vec<EntityJar>,
    models: &BTreeMap<String, (PathBuf, FilamentModel)>,
    extra_types: Vec<(EntityType, &'static EntityType)>,
    extra_factories: HashMap<&'static str, DynamicEntityFactory>,
) -> Result<(FilamentResourcePack, Vec<TagDefinition>)> {
    let mut tags = BTreeMap::<String, Vec<String>>::new();
    let mut targets = BTreeSet::new();
    let mut tempt = HashMap::new();
    let mut pack = FilamentResourcePack::default();
    let mut registrations = Vec::new();
    let mut factories = extra_factories;
    for (jar, entities) in jars {
        for (id, declaration) in entities {
            let blueprint = if let Some(animation) = &declaration.animation {
                let Some((model_jar, resource)) = models.get(&animation.model) else {
                    return Err(format!(
                        "{}: {id}: modelo {} ausente",
                        jar.display(),
                        animation.model
                    )
                    .into());
                };
                if resource.format == ModelFormat::AnimatedJavaBlueprint {
                    let parts =
                        pack.add(&animation.model, model_jar, resource)
                            .map_err(|error| {
                                format!("{}: {}: {error}", model_jar.display(), resource.entry)
                            })?;
                    Some(parts)
                } else {
                    eprintln!(
                        "{}: {id}: formato de modelo sin proyección ({})",
                        jar.display(),
                        animation.model
                    );
                    None
                }
            } else {
                None
            };
            let model = if let (Some(blueprint), Some(animation)) = (
                blueprint.filter(|model| !model.parts.is_empty()),
                &declaration.animation,
            ) {
                let clip = |name: Option<&str>| {
                    name.and_then(|name| match blueprint.compile_clip(name) {
                        Ok(clip) => Some(clip),
                        Err(error) => {
                            eprintln!("{}: {id}: {error}", jar.display());
                            None
                        }
                    })
                };
                let clips = [
                    clip(animation.idle_animation.as_deref()),
                    clip(animation.walk_animation.as_deref()),
                ];
                Some(
                    DisplayModel::compile(&blueprint.parts, declaration.properties.size, clips)
                        .map_err(|error| {
                            format!("{}: proyección de Filament {id}: {error}", jar.display())
                        })?,
                )
            } else {
                None
            };
            for tag in &declaration.entity_tags {
                tags.entry(tag.clone()).or_default().push(id.clone());
            }
            targets.extend(declaration.goals.iter().filter_map(|goal| {
                matches!(
                    goal.kind.as_str(),
                    "nearest_attackable_target_goal" | "look_at_mob_goal"
                )
                .then(|| goal.parameters.get("target")?.as_str())
                .flatten()
                .map(|target| {
                    if target.contains(':') {
                        target.to_owned()
                    } else {
                        format!("minecraft:{target}")
                    }
                })
            }));
            let tempt_lists = declaration
                .goals
                .iter()
                .find(|goal| goal.kind == "tempt_goal")
                .and_then(|goal| {
                    serde_json::from_value::<Tempt>(serde_json::Value::Object(
                        goal.parameters.clone(),
                    ))
                    .ok()
                })
                .map(|config| (config.items, config.item_tags))
                .unwrap_or_default();
            let visual = visual_type(&declaration)
                .map_err(|error| format!("{}: entidad Filament {id}: {error}", jar.display()))?;
            let (entity_type, options) = compile(declaration)
                .map_err(|error| format!("{}: entidad Filament {id}: {error}", jar.display()))?;
            let factory: DynamicEntityFactory = Box::new(move |entity| {
                let projection = model.as_ref().map(|model| Projection::new(model.clone()));
                FilamentMob::spawn(entity, options.clone(), projection)
            });
            tempt.insert(entity_type.resource_name, tempt_lists);
            factories.insert(entity_type.resource_name, factory);
            registrations.push((entity_type, visual));
        }
    }
    FILAMENT_IDS
        .set(tempt.keys().copied().collect())
        .map_err(|_| "entidades Filament ya instaladas")?;
    TEMPT_ITEMS
        .set(tempt)
        .map_err(|_| "entidades Filament ya instaladas")?;
    registrations.extend(extra_types);
    if !registrations.is_empty() {
        install_dynamic_entity_types(registrations)?;
    }
    if !factories.is_empty() {
        install_dynamic_entity_factories(factories)?;
    }
    for target in targets {
        if EntityType::from_name(&target).is_none() {
            return Err(
                format!("objetivo de Filament: tipo de entidad desconocido {target}").into(),
            );
        }
    }
    let tags = tags
        .into_iter()
        .map(|(name, members)| TagDefinition::appending(name, members))
        .collect();
    Ok((pack, tags))
}
