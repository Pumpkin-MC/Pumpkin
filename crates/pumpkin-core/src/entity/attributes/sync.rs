//! Attribute packets for Java and Bedrock clients.

use pumpkin_data::attributes::Attributes;
use pumpkin_protocol::bedrock::client::add_actor::SyncedAttribute;
use pumpkin_protocol::bedrock::client::update_attributes::CUpdateAttributes as BeUpdateAttributes;
use pumpkin_protocol::java::client::play::CUpdateAttributes as JeUpdateAttributes;

use crate::entity::living::LivingEntity;

/// Java attribute -> Bedrock attribute name. Java-only attributes are left out.
const BEDROCK_ATTRIBUTE_NAMES: &[(&Attributes, &str)] = &[
    (&Attributes::MAX_HEALTH, "minecraft:health"),
    (&Attributes::MAX_ABSORPTION, "minecraft:absorption"),
    (&Attributes::MOVEMENT_SPEED, "minecraft:movement"),
    (&Attributes::ATTACK_DAMAGE, "minecraft:attack_damage"),
    (&Attributes::FOLLOW_RANGE, "minecraft:follow_range"),
    (
        &Attributes::KNOCKBACK_RESISTANCE,
        "minecraft:knockback_resistance",
    ),
    (&Attributes::LUCK, "minecraft:luck"),
    (&Attributes::JUMP_STRENGTH, "minecraft:horse.jump_strength"),
    (
        &Attributes::SPAWN_REINFORCEMENTS,
        "minecraft:zombie.spawn_reinforcements",
    ),
    (
        &Attributes::FRICTION_MODIFIER,
        "minecraft:friction_modifier",
    ),
    (&Attributes::BOUNCINESS, "minecraft:bounciness"),
    (
        &Attributes::AIR_DRAG_MODIFIER,
        "minecraft:air_drag_modifier",
    ),
];

/// Bedrock name of `attribute`, `None` for a Java-only one.
#[must_use]
pub fn bedrock_attribute_name(attribute: &Attributes) -> Option<&'static str> {
    BEDROCK_ATTRIBUTE_NAMES
        .iter()
        .find(|(java, _)| java.id == attribute.id)
        .map(|&(_, name)| name)
}

/// A Bedrock attribute's current and default range and value.
struct BedrockAttributeValues {
    name: &'static str,
    min: f32,
    max: f32,
    current: f32,
    default_min: f32,
    default_max: f32,
    default: f32,
}

/// Bedrock `health` and `absorption` hold the current amount, capped by the Java maximum.
fn bedrock_attribute_values(
    living: &LivingEntity,
    attribute: &Attributes,
) -> Option<BedrockAttributeValues> {
    let name = bedrock_attribute_name(attribute)?;
    let values = if attribute.id == Attributes::MAX_HEALTH.id {
        let max = living.get_max_health();
        BedrockAttributeValues {
            name,
            min: 0.0,
            max,
            // Health is clamped only on the next tick after the max drops, and Bedrock
            // rejects a current value above the max it is sent with.
            current: living.health.load().clamp(0.0, max),
            default_min: 0.0,
            default_max: max,
            default: max,
        }
    } else if attribute.id == Attributes::MAX_ABSORPTION.id {
        let current = living.get_absorption();
        let max = living.get_max_absorption().max(current);
        BedrockAttributeValues {
            name,
            min: 0.0,
            max,
            current,
            default_min: 0.0,
            default_max: max,
            default: 0.0,
        }
    } else {
        let (min, max) = (attribute.min_value as f32, attribute.max_value as f32);
        BedrockAttributeValues {
            name,
            min,
            max,
            current: living.get_attribute_value(attribute) as f32,
            default_min: min,
            default_max: max,
            default: living.get_attribute_base(attribute) as f32,
        }
    };
    Some(values)
}

/// Base value of `attribute` for the entity's type.
fn type_base_value(living: &LivingEntity, attribute: &Attributes) -> f64 {
    living
        .entity
        .entity_type
        .attributes
        .iter()
        .find(|(type_attribute, _)| type_attribute.id == attribute.id)
        .map_or(attribute.default_value, |&(_, base)| base)
}

/// The Java update packet for the client-syncable `attributes`, `None` if there are none.
pub fn java_attribute_update(
    living: &LivingEntity,
    attributes: &[&Attributes],
) -> Option<JeUpdateAttributes> {
    use pumpkin_protocol::codec::var_int::VarInt;
    use pumpkin_protocol::java::client::play::AttributeModifier as JeAttrMod;
    use pumpkin_protocol::java::client::play::Property as JeProperty;

    let instances = living
        .attributes
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let properties: Vec<JeProperty> = attributes
        .iter()
        .filter(|attribute| attribute.client_syncable)
        .map(|attribute| {
            let (base_value, modifiers) = instances.get(&attribute.id).map_or_else(
                || (type_base_value(living, attribute), Vec::new()),
                |instance| {
                    let modifiers = instance
                        .modifiers
                        .iter()
                        .map(|m| JeAttrMod::new(m.id.clone(), m.amount, m.operation as i8))
                        .collect();
                    (instance.base_value, modifiers)
                },
            );
            JeProperty::new(VarInt(i32::from(attribute.id)), base_value, modifiers)
        })
        .collect();
    drop(instances);
    (!properties.is_empty())
        .then(|| JeUpdateAttributes::new(living.entity.entity_id.into(), properties))
}

/// The Bedrock update packet for the `attributes` Bedrock has, `None` if there are none.
///
/// Modifiers stay out: Bedrock keys them by UUID and applies its own for effects, sprinting
/// and equipment, so `current_value` carries the computed result instead.
pub fn bedrock_attribute_update(
    living: &LivingEntity,
    attributes: &[&Attributes],
) -> Option<BeUpdateAttributes> {
    use pumpkin_protocol::bedrock::client::update_attributes::AttributeData;
    use pumpkin_protocol::codec::var_ulong::VarULong;

    let attribute_list: Vec<AttributeData> = attributes
        .iter()
        .filter_map(|attribute| bedrock_attribute_values(living, attribute))
        .map(|values| AttributeData {
            min_value: values.min,
            max_value: values.max,
            current_value: values.current,
            default_min_value: values.default_min,
            default_max_value: values.default_max,
            default_value: values.default,
            name: values.name.into(),
            modifiers: Vec::new(),
        })
        .collect();
    (!attribute_list.is_empty()).then_some(BeUpdateAttributes {
        target_runtime_id: VarULong(living.entity.entity_id as u64),
        attribute_list,
        tick: VarULong(0),
    })
}

/// The `AddActor` attribute list for the `attributes` Bedrock has.
pub fn bedrock_synced_attributes(
    living: &LivingEntity,
    attributes: &[&Attributes],
) -> Vec<SyncedAttribute> {
    attributes
        .iter()
        .filter_map(|attribute| bedrock_attribute_values(living, attribute))
        .map(|values| SyncedAttribute {
            attribute_name: values.name.into(),
            min_value: values.min,
            current_value: values.current,
            max_value: values.max,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bedrock_attribute_names() {
        assert_eq!(
            bedrock_attribute_name(&Attributes::MOVEMENT_SPEED),
            Some("minecraft:movement")
        );
        assert_eq!(
            bedrock_attribute_name(&Attributes::MAX_HEALTH),
            Some("minecraft:health")
        );
        assert_eq!(
            bedrock_attribute_name(&Attributes::JUMP_STRENGTH),
            Some("minecraft:horse.jump_strength")
        );
        assert_eq!(
            bedrock_attribute_name(&Attributes::SPAWN_REINFORCEMENTS),
            Some("minecraft:zombie.spawn_reinforcements")
        );
        for java_only in [
            &Attributes::ARMOR,
            &Attributes::FLYING_SPEED,
            &Attributes::GRAVITY,
            &Attributes::SCALE,
            &Attributes::WATER_MOVEMENT_EFFICIENCY,
        ] {
            assert_eq!(
                bedrock_attribute_name(java_only),
                None,
                "{}",
                java_only.name
            );
        }
        let mut names: Vec<&str> = BEDROCK_ATTRIBUTE_NAMES
            .iter()
            .map(|&(_, name)| name)
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), BEDROCK_ATTRIBUTE_NAMES.len());
    }
}
