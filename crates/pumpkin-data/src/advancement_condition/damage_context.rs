use super::{
    ContextEntity, FloatBounds, Value,
    context::{double_bounds, optional, validate_keys},
};

#[derive(Clone, Debug, PartialEq)]
pub struct DamageContextPredicate {
    pub dealt: Option<FloatBounds>,
    pub taken: Option<FloatBounds>,
    pub source_entity: Option<ContextEntity>,
    pub blocked: Option<bool>,
    pub damage_type: Option<DamageSourceContextPredicate>,
}

impl DamageContextPredicate {
    pub(super) fn compile(value: &Value) -> Option<Self> {
        validate_keys(
            value,
            &["dealt", "taken", "source_entity", "blocked", "type"],
        )?;
        Some(Self {
            dealt: optional(value, "dealt", double_bounds)?,
            taken: optional(value, "taken", double_bounds)?,
            source_entity: optional(value, "source_entity", ContextEntity::compile)?,
            blocked: optional(value, "blocked", Value::as_bool)?,
            damage_type: optional(value, "type", DamageSourceContextPredicate::compile)?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DamageSourceContextPredicate {
    pub tags: Vec<(Vec<String>, bool)>,
    pub direct_entity: Option<ContextEntity>,
    pub source_entity: Option<ContextEntity>,
    pub is_direct: Option<bool>,
}

impl DamageSourceContextPredicate {
    pub(super) fn compile(value: &Value) -> Option<Self> {
        validate_keys(
            value,
            &["tags", "direct_entity", "source_entity", "is_direct"],
        )?;
        Some(Self {
            tags: optional(value, "tags", |value| {
                value
                    .as_array()?
                    .iter()
                    .map(|tag| {
                        let expected = tag.get("expected")?.as_bool()?;
                        let value = tag.get("id")?;
                        let patterns = match value {
                            Value::Array(values) => values
                                .iter()
                                .map(|value| value.as_str().map(ToString::to_string))
                                .collect::<Option<Vec<_>>>()?,
                            Value::String(pattern) => vec![pattern.clone()],
                            _ => return None,
                        };
                        patterns
                            .iter()
                            .all(|pattern| valid_damage_type_pattern(pattern))
                            .then_some((patterns, expected))
                    })
                    .collect()
            })?
            .unwrap_or_default(),
            direct_entity: optional(value, "direct_entity", ContextEntity::compile)?,
            source_entity: optional(value, "source_entity", ContextEntity::compile)?,
            is_direct: optional(value, "is_direct", Value::as_bool)?,
        })
    }
}

fn valid_damage_type_pattern(pattern: &str) -> bool {
    if let Some(tag) = pattern.strip_prefix('#') {
        crate::tag::get_tag_values(crate::tag::RegistryKey::DamageType, tag).is_some()
            || (!tag.contains(':')
                && crate::tag::get_tag_values(
                    crate::tag::RegistryKey::DamageType,
                    &format!("minecraft:{tag}"),
                )
                .is_some())
    } else {
        crate::damage::DamageType::from_name(pattern.strip_prefix("minecraft:").unwrap_or(pattern))
            .is_some()
    }
}
