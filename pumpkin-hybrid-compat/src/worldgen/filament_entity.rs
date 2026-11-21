//! Declarations read from Filament's `entity` and `model` resource directories.

use super::tags::valid_resource_id;
use crate::Result;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilamentEntity {
    pub id: String,
    #[serde(default = "pig")]
    pub entity_type: String,
    #[serde(default)]
    pub translations: BTreeMap<String, String>,
    pub animation: Option<Animation>,
    pub properties: EntityProperties,
    #[serde(default)]
    pub goals: Vec<Goal>,
    #[serde(default)]
    pub entity_tags: Vec<String>,
    #[serde(default)]
    pub attributes: BTreeMap<String, f64>,
    pub movement: Option<Map<String, Value>>,
    pub spawn: Option<Map<String, Value>>,
    #[serde(default, alias = "behavior", alias = "behaviors", alias = "behaviours")]
    pub behaviour: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Animation {
    pub model: String,
    pub idle_animation: Option<String>,
    pub walk_animation: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Goal {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub priority: i32,
    #[serde(flatten)]
    pub parameters: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityProperties {
    #[serde(default = "default_size")]
    pub size: [f32; 2],
    pub category: Category,
    #[serde(default)]
    pub sounds: Sounds,
    pub food: Option<Vec<String>>,
    pub offspring: Option<String>,
    #[serde(default = "sound_interval")]
    pub ambient_sound_interval: u32,
    #[serde(default = "experience")]
    pub xp_reward: u32,
    #[serde(default)]
    pub is_sun_sensitive: bool,
    #[serde(default)]
    pub can_pickup_loot: bool,
    #[serde(default = "yes")]
    pub should_despawn_in_peaceful: bool,
    #[serde(default)]
    pub invulnerable: bool,
    #[serde(default)]
    pub fire_immune: bool,
    #[serde(default)]
    pub no_save: bool,
    #[serde(default)]
    pub no_summon: bool,
    #[serde(default)]
    pub no_physics: bool,
    #[serde(default)]
    pub can_use_portal: bool,
    #[serde(default)]
    pub can_be_leashed: bool,
    #[serde(default)]
    pub despawn_when_far_away: bool,
    #[serde(default)]
    pub force_enemy: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
    Misc,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sounds {
    pub ambient: Option<String>,
    pub swim: Option<String>,
    pub swim_splash: Option<String>,
    pub hurt: Option<String>,
    pub death: Option<String>,
    pub fall: Option<FallSounds>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FallSounds {
    pub small: Option<String>,
    pub big: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelFormat {
    AnimatedJavaBlueprint,
    AnimatedJavaModel,
    Blockbench,
}

#[derive(Debug)]
pub struct FilamentModel {
    pub format: ModelFormat,
    /// The winning ZIP entry, including its overlay directory when applicable.
    pub entry: String,
}

fn pig() -> String {
    "minecraft:pig".into()
}

const fn default_size() -> [f32; 2] {
    [1.0; 2]
}

const fn sound_interval() -> u32 {
    80
}

const fn experience() -> u32 {
    5
}

const fn yes() -> bool {
    true
}

impl FilamentEntity {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let mut declaration: Self = serde_json::from_slice(bytes)?;
        if !declaration.id.contains(':')
            || declaration.id.starts_with("minecraft:")
            || !valid_resource_id(&declaration.id)
        {
            return Err(format!("ID de entidad de Filament inválido {:?}", declaration.id).into());
        }
        if declaration
            .properties
            .size
            .iter()
            .any(|size| !size.is_finite() || *size <= 0.0)
        {
            return Err(format!(
                "{}: el tamaño de la entidad debe ser positivo",
                declaration.id
            )
            .into());
        }
        qualify(&mut declaration.entity_type)?;
        if let Some(animation) = &mut declaration.animation {
            qualify(&mut animation.model)?;
        }
        for tag in &mut declaration.entity_tags {
            qualify(tag)?;
        }
        for goal in &declaration.goals {
            if !valid_resource_id(&goal.kind) {
                return Err(format!(
                    "{}: tipo de objetivo inválido {:?}",
                    declaration.id, goal.kind
                )
                .into());
            }
        }
        for attribute in declaration.attributes.keys() {
            if !valid_resource_id(attribute) {
                return Err(
                    format!("{}: ID de atributo inválido {attribute:?}", declaration.id).into(),
                );
            }
        }
        Ok(declaration)
    }
}

fn qualify(id: &mut String) -> Result<()> {
    if !valid_resource_id(id) {
        return Err(format!("ID de recurso de entidad inválido {id:?}").into());
    }
    if !id.contains(':') {
        id.insert_str(0, "minecraft:");
    }
    Ok(())
}
