use super::{CriterionConditions, Value};

impl CriterionConditions {
    /// Compiles validated, resolved conditions without dropping unsupported constraints.
    pub(crate) fn compile(trigger: &str, value: &Value) -> Self {
        let mut paths = Vec::new();
        let Some(fields) = value.as_object() else {
            return Self::Unsupported {
                conditions: value.clone(),
                paths: vec!["$".to_owned()],
            };
        };
        for (name, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
            let supported = match (trigger, name.as_str()) {
                ("minecraft:inventory_changed", "items") => {
                    if let Some(items) = value.as_array() {
                        for (index, item) in items.iter().enumerate() {
                            item_constraints(item, &format!("items[{index}]"), true, &mut paths);
                        }
                        true
                    } else {
                        false
                    }
                }
                ("minecraft:inventory_changed", "slots") => {
                    value.as_object().is_some_and(|slots| {
                        ["empty", "full", "occupied"]
                            .iter()
                            .all(|key| slots.get(*key).is_none_or(int_bounds))
                    })
                }
                ("minecraft:changed_dimension", "to") => value.is_string(),
                ("minecraft:enter_block" | "minecraft:slide_down_block", "blocks") => {
                    resolved_ids(value)
                }
                ("minecraft:construct_beacon", "level") => int_bounds(value),
                ("minecraft:player_killed_entity", "entity") => entity_constraints(value),
                ("minecraft:player_killed_entity", "killing_blow") => damage_constraints(value),
                (
                    "minecraft:consume_item"
                    | "minecraft:filled_bucket"
                    | "minecraft:using_item"
                    | "minecraft:used_totem"
                    | "minecraft:shot_crossbow",
                    "item",
                ) => {
                    item_constraints(value, "item", false, &mut paths);
                    true
                }
                ("minecraft:recipe_crafted" | "minecraft:recipe_unlocked", "recipes") => {
                    resolved_ids(value) && !value.as_array().is_some_and(Vec::is_empty)
                }
                ("minecraft:recipe_crafted", "ingredients") => {
                    value.as_array().is_some_and(Vec::is_empty)
                }
                _ => false,
            };
            if !supported {
                paths.push(name.clone());
            }
        }
        if paths.is_empty() {
            let compiled = Self::from_value(trigger, value);
            if matches!(compiled, Self::Custom { .. }) {
                Self::Unsupported {
                    conditions: value.clone(),
                    paths: vec!["trigger".to_owned()],
                }
            } else {
                compiled
            }
        } else {
            Self::Unsupported {
                conditions: value.clone(),
                paths,
            }
        }
    }

    pub const fn is_supported(&self) -> bool {
        !matches!(self, Self::Unsupported { .. } | Self::Custom { .. })
    }

    pub fn unsupported_paths(&self) -> &[String] {
        match self {
            Self::Unsupported { paths, .. } => paths,
            _ => &[],
        }
    }
}

fn resolved_ids(value: &Value) -> bool {
    let direct = |value: &Value| value.as_str().is_some_and(|id| !id.starts_with('#'));
    value
        .as_array()
        .map_or_else(|| direct(value), |values| values.iter().all(direct))
}

fn item_constraints(value: &Value, path: &str, count: bool, paths: &mut Vec<String>) {
    let Some(fields) = value.as_object() else {
        paths.push(path.to_owned());
        return;
    };
    for (name, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
        let supported = match name.as_str() {
            "items" => resolved_ids(value),
            "count" => count && int_bounds(value),
            "components" | "predicates" => value.as_object().is_some_and(serde_json::Map::is_empty),
            // ItemPredicate.CODEC ignores unknown record fields.
            _ => true,
        };
        if !supported {
            paths.push(format!("{path}.{name}"));
        }
    }
}

fn int_bounds(value: &Value) -> bool {
    value.is_null()
        || value.as_i64().is_some()
        || value.as_object().is_some_and(|fields| {
            ["min", "max"].iter().all(|key| {
                fields
                    .get(*key)
                    .is_none_or(|value| value.is_null() || value.as_i64().is_some())
            }) && fields
                .get("min")
                .and_then(Value::as_i64)
                .zip(fields.get("max").and_then(Value::as_i64))
                .is_none_or(|(min, max)| min <= max)
        })
}

fn entity_constraints(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    if fields.get("type").and_then(Value::as_str) == Some("minecraft:entity_properties") {
        return fields.get("entity").and_then(Value::as_str) == Some("this")
            && fields.get("predicate").is_none_or(entity_constraints);
    }
    raw_entity_constraints(value)
}

fn raw_entity_constraints(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.iter().all(|(name, value)| {
            value.is_null()
                || matches!(name.as_str(), "minecraft:entity_type") && resolved_ids(value)
        })
    })
}

fn damage_constraints(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.iter().all(|(name, value)| {
            value.is_null()
                || match name.as_str() {
                    "direct_entity" => raw_entity_constraints(value),
                    "tags" => value.as_array().is_some_and(|tags| {
                        tags.iter().all(|tag| {
                            tag.get("id").is_some_and(resolved_ids)
                                && tag.get("expected").is_some_and(Value::is_boolean)
                        })
                    }),
                    _ => false,
                }
        })
    })
}
