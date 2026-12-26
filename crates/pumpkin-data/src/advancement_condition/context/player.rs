use super::{
    ContextEntity, FloatBounds, IntBounds, Value, component_int_bounds, double_bounds, optional,
    validate_keys,
};
use crate::{
    Block,
    entity_type::EntityType,
    item::Item,
    statistic::{CustomStatistic, StatisticCategory},
};
use pumpkin_util::identifier::Identifier;

#[derive(Clone, Debug, PartialEq)]
pub struct ContextPlayer {
    pub level: Option<IntBounds>,
    pub food_level: Option<IntBounds>,
    pub saturation: Option<FloatBounds>,
    pub gamemodes: Option<Vec<String>>,
    pub stats: Vec<(StatisticCategory, i32, Option<IntBounds>)>,
    pub recipes: Vec<(String, bool)>,
    pub advancements: Vec<(Identifier, PlayerAdvancementPredicate)>,
    pub looking_at: Option<Box<ContextEntity>>,
    pub input: Vec<(u8, bool)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerAdvancementPredicate {
    Done(bool),
    Criteria(Vec<(String, bool)>),
}

impl ContextPlayer {
    pub fn compile(value: &Value) -> Option<Self> {
        validate_keys(
            value,
            &[
                "level",
                "food",
                "gamemode",
                "stats",
                "recipes",
                "advancements",
                "looking_at",
                "input",
            ],
        )?;
        let food = value.get("food").filter(|value| !value.is_null());
        if let Some(food) = food {
            validate_keys(food, &["level", "saturation"])?;
        }
        let food_bound = |name, decode: fn(&Value) -> Option<IntBounds>| {
            food.map_or(Some(None), |food| optional(food, name, decode))
        };
        let inputs = [
            "forward", "backward", "left", "right", "jump", "sneak", "sprint",
        ];
        Some(Self {
            level: optional(value, "level", component_int_bounds)?,
            food_level: food_bound("level", component_int_bounds)?,
            saturation: food.map_or(Some(None), |food| {
                optional(food, "saturation", double_bounds)
            })?,
            gamemodes: optional(value, "gamemode", |value| {
                value
                    .as_array()?
                    .iter()
                    .map(|value| {
                        let name = value.as_str()?;
                        matches!(name, "survival" | "creative" | "adventure" | "spectator")
                            .then(|| name.to_owned())
                    })
                    .collect()
            })?,
            stats: optional(value, "stats", |value| {
                value.as_array()?.iter().map(stat).collect()
            })?
            .unwrap_or_default(),
            recipes: optional(value, "recipes", |value| {
                value
                    .as_object()?
                    .iter()
                    .map(|(key, value)| {
                        Some((Identifier::parse(key).ok()?.to_string(), value.as_bool()?))
                    })
                    .collect()
            })?
            .unwrap_or_default(),
            advancements: optional(value, "advancements", |value| {
                value
                    .as_object()?
                    .iter()
                    .map(|(key, value)| {
                        let predicate = if let Some(done) = value.as_bool() {
                            PlayerAdvancementPredicate::Done(done)
                        } else {
                            PlayerAdvancementPredicate::Criteria(
                                value
                                    .as_object()?
                                    .iter()
                                    .map(|(key, value)| Some((key.clone(), value.as_bool()?)))
                                    .collect::<Option<_>>()?,
                            )
                        };
                        Some((Identifier::parse(key).ok()?, predicate))
                    })
                    .collect()
            })?
            .unwrap_or_default(),
            looking_at: optional(value, "looking_at", |value| {
                ContextEntity::compile(value).map(Box::new)
            })?,
            input: optional(value, "input", |value| {
                validate_keys(value, &inputs)?;
                let mut result = Vec::new();
                for (index, name) in inputs.iter().enumerate() {
                    if let Some(expected) = optional(value, name, Value::as_bool)? {
                        result.push((1 << index, expected));
                    }
                }
                Some(result)
            })?
            .unwrap_or_default(),
        })
    }
}

fn stat(value: &Value) -> Option<(StatisticCategory, i32, Option<IntBounds>)> {
    validate_keys(value, &["type", "stat", "value"])?;
    let category = StatisticCategory::from_registry_key(value.get("type")?.as_str()?)?;
    let name = value.get("stat")?.as_str()?;
    let id = match category {
        StatisticCategory::Mined => i32::from(
            Block::from_registry_key(name.strip_prefix("minecraft:").unwrap_or(name))?
                .id
                .as_u16(),
        ),
        StatisticCategory::Killed | StatisticCategory::KilledBy => {
            i32::from(EntityType::from_name(name.strip_prefix("minecraft:").unwrap_or(name))?.id)
        }
        StatisticCategory::Custom => CustomStatistic::from_registry_key(name)? as i32,
        _ => {
            i32::from(Item::from_registry_key(name.strip_prefix("minecraft:").unwrap_or(name))?.id)
        }
    };
    Some((
        category,
        id,
        optional(value, "value", component_int_bounds)?,
    ))
}
