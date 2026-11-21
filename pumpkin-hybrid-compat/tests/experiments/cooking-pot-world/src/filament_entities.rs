//! Compiles Filament's declarative server mobs into Pumpkin's entity and goal registries.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;

use pumpkin_core::entity::ai::brain::BrainState;
use pumpkin_core::entity::ai::goal::{
    look_around::RandomLookAroundGoal, look_at_entity::LookAtEntityGoal,
    wander_around::WanderAroundGoal,
};
use pumpkin_core::entity::mob::{Mob, MobEntity};
use pumpkin_core::entity::r#type::{DynamicEntityFactory, install_dynamic_entity_factories};
use pumpkin_core::entity::{Entity, EntityBase};
use pumpkin_data::attributes::Attributes;
use pumpkin_data::entity::{
    EntityAttachments, EntityType, MobCategory, install_dynamic_entity_types,
};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_hybrid_compat::Result;
use pumpkin_hybrid_compat::worldgen::filament_entity::{Category, FilamentEntity, Goal};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::Difficulty;
use pumpkin_util::version::JavaMinecraftVersion;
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
}

enum MobGoal {
    LookAtPlayer(LookAtPlayer),
    LookAround,
    WaterAvoidingStroll(WaterAvoidingStroll),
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
                let config: LookAtPlayer = serde_json::from_value(parameters)?;
                if !matches!(config.target.as_str(), "player" | "minecraft:player")
                    || !(0.0..=1.0).contains(&config.probability)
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
            _ => return Err(format!("meta de Filament no admitida: {}", goal.kind).into()),
        };
        Ok((priority, kind))
    }
}

struct FilamentMob {
    mob: MobEntity,
    options: Arc<MobOptions>,
}

impl FilamentMob {
    fn spawn(entity: Entity, options: Arc<MobOptions>) -> Arc<dyn EntityBase> {
        entity.invulnerable.store(options.invulnerable, Relaxed);
        entity.no_physics.store(options.no_physics, Relaxed);
        let mob = MobEntity::new(entity);
        mob.set_can_pick_up_loot(options.can_pick_up_loot);
        let instance = Arc::new(Self { mob, options });
        for (priority, goal) in &instance.options.goals {
            match goal {
                MobGoal::LookAtPlayer(config) => {
                    let mob: Arc<dyn Mob> = instance.clone();
                    instance.mob.add_goal(
                        *priority,
                        LookAtEntityGoal::new(
                            Arc::downgrade(&mob),
                            &EntityType::PLAYER,
                            config.look_distance,
                            config.probability,
                            config.only_horizontal,
                        ),
                    );
                }
                MobGoal::LookAround => instance
                    .mob
                    .add_goal(*priority, RandomLookAroundGoal::default()),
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

    fn mob_java_spawn_metadata(&self, _version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        // The Java client receives a block display. Mob flags stay in the Rust simulation.
        None
    }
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

fn compile(declaration: FilamentEntity) -> Result<(EntityType, Arc<MobOptions>)> {
    let properties = declaration.properties;
    if declaration.entity_type != "minecraft:block_display" {
        return Err(format!(
            "tipo visible de Filament no admitido {}",
            declaration.entity_type
        )
        .into());
    }
    if !declaration.entity_tags.is_empty()
        || !declaration.behaviour.is_empty()
        || declaration.movement.is_some()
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

pub(super) fn install(jars: Vec<EntityJar>, models: &BTreeSet<String>) -> Result<()> {
    let mut registrations = Vec::new();
    let mut factories = HashMap::<_, DynamicEntityFactory>::new();
    for (jar, entities) in jars {
        for (id, declaration) in entities {
            if let Some(animation) = &declaration.animation {
                if !models.contains(&animation.model) {
                    return Err(format!(
                        "{}: {id}: modelo {} ausente",
                        jar.display(),
                        animation.model
                    )
                    .into());
                }
                eprintln!(
                    "{}: {id}: proyección animada pendiente ({})",
                    jar.display(),
                    animation.model
                );
            }
            let (entity_type, options) = compile(declaration)
                .map_err(|error| format!("{}: entidad Filament {id}: {error}", jar.display()))?;
            let factory: DynamicEntityFactory =
                Box::new(move |entity| FilamentMob::spawn(entity, options.clone()));
            factories.insert(entity_type.resource_name, factory);
            registrations.push((entity_type, &EntityType::BLOCK_DISPLAY));
        }
    }
    if !registrations.is_empty() {
        install_dynamic_entity_types(registrations)?;
        install_dynamic_entity_factories(factories)?;
    }
    Ok(())
}
