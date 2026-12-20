use super::{
    ContextEntity, FloatBounds, Value,
    context::{double_bounds, optional},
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
        value.as_object()?;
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
    pub tags: Vec<(Vec<u8>, bool)>,
    pub direct_entity: Option<ContextEntity>,
    pub source_entity: Option<ContextEntity>,
    pub is_direct: Option<bool>,
}

impl DamageSourceContextPredicate {
    pub(super) fn compile(value: &Value) -> Option<Self> {
        value.as_object()?;
        Some(Self {
            tags: optional(value, "tags", |value| {
                value
                    .as_array()?
                    .iter()
                    .map(|tag| {
                        let expected = tag.get("expected")?.as_bool()?;
                        let value = tag.get("id")?;
                        let parse = |value: &Value| {
                            let name = value.as_str()?;
                            crate::damage::DamageType::from_name(
                                name.strip_prefix("minecraft:").unwrap_or(name),
                            )
                            .map(|kind| kind.id)
                        };
                        let set = match value {
                            Value::Array(values) => {
                                values.iter().map(parse).collect::<Option<_>>()?
                            }
                            _ => vec![parse(value)?],
                        };
                        Some((set, expected))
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
