use super::tags::valid_resource_id;
use crate::Result;
use serde_json::Value;

pub(super) fn validate(value: &Value) -> Result<()> {
    if !value.is_object() {
        return Err("se requiere un objeto de predicado".into());
    }
    condition(value, 0)
}

fn condition(value: &Value, depth: usize) -> Result<()> {
    if depth >= 64 {
        return Err("predicado anidado más de 64 niveles".into());
    }
    if let Some(terms) = value.as_array() {
        return terms.iter().try_for_each(|term| condition(term, depth + 1));
    }
    if let Some(name) = value.as_str() {
        return if valid_resource_id(name) {
            Ok(())
        } else {
            Err(format!("referencia a predicado inválida {name}").into())
        };
    }
    let fields = value.as_object().ok_or("se requiere un predicado")?;
    let kind = fields
        .get("type")
        .and_then(Value::as_str)
        .ok_or("type requerido")?;
    let valid = match bare(kind) {
        "all_of" | "any_of" => {
            let terms = value
                .get("terms")
                .and_then(Value::as_array)
                .ok_or("terms requerido")?;
            terms
                .iter()
                .try_for_each(|term| condition(term, depth + 1))?;
            fields.len() == 2
        }
        "inverted" => {
            condition(value.get("term").ok_or("term requerido")?, depth + 1)?;
            fields.len() == 2
        }
        "location_check" => fields.len() == 2 && value.get("predicate").is_some_and(valid_location),
        "entity_properties" => {
            fields.len() == 3
                && value.get("entity").and_then(Value::as_str) == Some("this")
                && value
                    .get("predicate")
                    .is_some_and(|entity| valid_entity(entity, depth + 1))
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!("{kind}: predicado fuera del contrato").into())
    }
}

fn bare(key: &str) -> &str {
    key.strip_prefix("minecraft:").unwrap_or(key)
}

fn members(value: &Value, valid: impl Fn(&str, &Value) -> bool) -> bool {
    value
        .as_object()
        .is_some_and(|fields| fields.iter().all(|(key, value)| valid(key, value)))
}

fn selectors(value: &Value) -> bool {
    match value {
        Value::String(id) => valid_resource_id(id.strip_prefix('#').unwrap_or(id)),
        Value::Array(ids) => ids
            .iter()
            .all(|id| id.as_str().is_some_and(valid_resource_id)),
        _ => false,
    }
}

fn bounds(value: &Value, numeric: impl Fn(&Value) -> bool) -> bool {
    numeric(value)
        || members(value, |key, val| {
            matches!(key, "min" | "max") && numeric(val)
        }) && value
            .get("min")
            .and_then(Value::as_f64)
            .zip(value.get("max").and_then(Value::as_f64))
            .is_none_or(|(min, max)| min <= max)
}

fn valid_location(predicate: &Value) -> bool {
    members(predicate, |key, val| match bare(key) {
        "biomes" => selectors(val),
        "dimension" => val.as_str().is_some_and(valid_resource_id),
        "position" => members(val, |axis, b| {
            matches!(axis, "x" | "y" | "z") && bounds(b, Value::is_number)
        }),
        "can_see_sky" => val.is_boolean(),
        "light" => members(val, |key, b| {
            key == "light" && bounds(b, |n| n.as_i64().is_some_and(|n| i32::try_from(n).is_ok()))
        }),
        _ => false,
    })
}

fn valid_entity(predicate: &Value, depth: usize) -> bool {
    if depth >= 64 {
        return false;
    }
    members(predicate, |key, val| match bare(key) {
        "location" => valid_location(val),
        "entity_type" => selectors(val),
        "flags" => members(val, |key, flag| {
            matches!(
                key,
                "is_sneaking"
                    | "is_sprinting"
                    | "is_swimming"
                    | "is_baby"
                    | "is_on_fire"
                    | "is_on_ground"
            ) && flag.is_boolean()
        }),
        "movement" => members(val, |key, b| {
            matches!(key, "horizontal_speed" | "vertical_speed" | "fall_distance")
                && bounds(b, Value::is_number)
        }),
        "slots" => members(val, |slot, item| {
            matches!(
                slot,
                "weapon.*"
                    | "weapon.mainhand"
                    | "weapon.offhand"
                    | "armor.head"
                    | "armor.chest"
                    | "armor.legs"
                    | "armor.feet"
            ) && item.as_object().is_some_and(|fields| fields.len() == 1)
                && item.get("items").is_some_and(selectors)
        }),
        "type_specific/player" => members(val, |key, field| match key {
            "advancements" => members(field, |id, progress| {
                valid_resource_id(id)
                    && (progress.is_boolean()
                        || progress
                            .as_object()
                            .is_some_and(|criteria| criteria.values().all(Value::is_boolean)))
            }),
            "looking_at" => valid_entity(field, depth + 1),
            _ => false,
        }),
        _ => false,
    })
}

/// Visits the explicitly named dependencies of a validated predicate.
pub fn visit_predicate_references(value: &Value, visit: &mut impl FnMut(&str)) {
    if let Some(name) = value.as_str() {
        visit(name);
        return;
    }
    if let Some(terms) = value.as_array() {
        for term in terms {
            visit_predicate_references(term, visit);
        }
        return;
    }
    let Some(fields) = value.as_object() else {
        return;
    };
    if let Some(terms) = fields.get("terms") {
        visit_predicate_references(terms, visit);
    }
    if let Some(term) = fields.get("term") {
        visit_predicate_references(term, visit);
    }
}

#[cfg(test)]
mod tests {
    use super::validate;
    use serde_json::json;

    #[test]
    fn validates_looking_at_with_advancement_requirements() {
        let mut value = json!({
            "type": "minecraft:entity_properties",
            "entity": "this",
            "predicate": {
                "minecraft:type_specific/player": {
                    "looking_at": { "minecraft:entity_type": "example:creature" },
                    "advancements": { "example:surveyor": true }
                }
            }
        });
        assert!(validate(&value).is_ok());
        let looking_at = &mut value["predicate"]["minecraft:type_specific/player"]["looking_at"];
        *looking_at = json!({ "minecraft:entity_type": "bad name" });
        assert!(validate(&value).is_err());
    }
}
