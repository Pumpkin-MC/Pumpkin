//! Attributes and their modifiers, like `effect` for status effects.

use crate::entity::EntityBase;
use crate::entity::living::LivingEntity;
use pumpkin_data::AttributeModifierSlot;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::entity::EntityType;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::bedrock::client::add_actor::SyncedAttribute;
use pumpkin_protocol::bedrock::client::update_attributes::CUpdateAttributes as BeUpdateAttributes;
use pumpkin_protocol::java::client::play::CUpdateAttributes as JeUpdateAttributes;
use rustc_hash::FxHashMap;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

pub mod armor;
pub mod living;
pub mod max_absorption;
pub mod max_health;
pub mod movement_speed;

/// Behaviour an attribute has beyond its value, like `MobEffect` for effects.
pub trait AttributeBehaviour: Send + Sync {
    /// Vanilla `LivingEntity.onAttributeUpdated`, after the attribute's value changed.
    fn on_updated(&self, living: &LivingEntity, caller: &dyn EntityBase);
}

/// Attributes with behaviour beyond their value.
static ATTRIBUTE_BEHAVIOURS: &[(&Attributes, &dyn AttributeBehaviour)] = &[
    (&Attributes::MAX_HEALTH, &max_health::MaxHealth),
    (&Attributes::MAX_ABSORPTION, &max_absorption::MaxAbsorption),
];

#[must_use]
pub fn get_attribute_behaviour(id: u8) -> Option<&'static dyn AttributeBehaviour> {
    ATTRIBUTE_BEHAVIOURS
        .iter()
        .find(|(attribute, _)| attribute.id == id)
        .map(|&(_, behaviour)| behaviour)
}

pub fn attributes_by_id(id: u8) -> Option<&'static Attributes> {
    Attributes::ALL.iter().find(|attr| attr.id == id)
}

pub const fn attribute_modifier_slot_matches(
    modifier_slot: &AttributeModifierSlot,
    equipment_slot: &EquipmentSlot,
) -> bool {
    match modifier_slot {
        AttributeModifierSlot::Any => true,
        AttributeModifierSlot::MainHand => matches!(equipment_slot, EquipmentSlot::MainHand(_)),
        AttributeModifierSlot::OffHand => matches!(equipment_slot, EquipmentSlot::OffHand(_)),
        AttributeModifierSlot::Hand => {
            matches!(
                equipment_slot,
                EquipmentSlot::MainHand(_) | EquipmentSlot::OffHand(_)
            )
        }
        AttributeModifierSlot::Feet => matches!(equipment_slot, EquipmentSlot::Feet(_)),
        AttributeModifierSlot::Legs => matches!(equipment_slot, EquipmentSlot::Legs(_)),
        AttributeModifierSlot::Chest => matches!(equipment_slot, EquipmentSlot::Chest(_)),
        AttributeModifierSlot::Head => matches!(equipment_slot, EquipmentSlot::Head(_)),
        AttributeModifierSlot::Armor => matches!(
            equipment_slot,
            EquipmentSlot::Feet(_)
                | EquipmentSlot::Legs(_)
                | EquipmentSlot::Chest(_)
                | EquipmentSlot::Head(_)
        ),
        AttributeModifierSlot::Body => matches!(equipment_slot, EquipmentSlot::Body(_)),
        AttributeModifierSlot::Saddle => matches!(equipment_slot, EquipmentSlot::Saddle(_)),
    }
}

#[derive(Clone, Debug, Copy, PartialEq, Eq)]
#[repr(i8)]
pub enum ModifierOperation {
    Add = 0,           // add value
    MultiplyBase = 1,  // multiply base (base * (1 + x))
    MultiplyTotal = 2, // multiply total (applied last)
}

impl ModifierOperation {
    const fn name(self) -> &'static str {
        match self {
            Self::Add => "add_value",
            Self::MultiplyBase => "add_multiplied_base",
            Self::MultiplyTotal => "add_multiplied_total",
        }
    }

    fn from_name(name: &str) -> Option<Self> {
        match name {
            "add_value" => Some(Self::Add),
            "add_multiplied_base" => Some(Self::MultiplyBase),
            "add_multiplied_total" => Some(Self::MultiplyTotal),
            _ => None,
        }
    }
}

impl From<pumpkin_data::data_component_impl::Operation> for ModifierOperation {
    fn from(operation: pumpkin_data::data_component_impl::Operation) -> Self {
        use pumpkin_data::data_component_impl::Operation;
        match operation {
            Operation::AddValue => Self::Add,
            Operation::AddMultipliedBase => Self::MultiplyBase,
            Operation::AddMultipliedTotal => Self::MultiplyTotal,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Modifier {
    pub id: String,
    pub amount: f64,
    pub operation: ModifierOperation,
}

/// A modifier with a fixed id that an entity switches on and off, e.g. sprinting speed.
#[derive(Clone, Copy, Debug)]
pub struct ModifierSpec {
    pub attribute: &'static Attributes,
    pub id: &'static str,
    pub amount: f64,
    pub operation: ModifierOperation,
    /// Saved with the entity.
    pub permanent: bool,
}

impl ModifierSpec {
    #[must_use]
    pub const fn new(
        attribute: &'static Attributes,
        id: &'static str,
        amount: f64,
        operation: ModifierOperation,
    ) -> Self {
        Self {
            attribute,
            id,
            amount,
            operation,
            permanent: false,
        }
    }

    #[must_use]
    pub const fn permanent(mut self) -> Self {
        self.permanent = true;
        self
    }

    /// The modifier with `amount` in place of the default one.
    #[must_use]
    pub fn modifier(&self, amount: f64) -> Modifier {
        Modifier {
            id: self.id.to_owned(),
            amount,
            operation: self.operation,
        }
    }
}

/// Per-entity attribute instance used at runtime.
#[derive(Debug)]
pub struct AttributeInstance {
    pub base_value: f64,
    pub modifiers: Vec<Modifier>,
    pub permanent_modifiers: Vec<String>,
    pub cached_value: AtomicU64,
    pub dirty: AtomicBool,
    /// Vanilla `AttributeMap.attributesToUpdate` membership, drained by the owner's tick.
    pub updated: AtomicBool,
    /// Vanilla `AttributeMap.attributesToSync` membership, drained by the entity tracker.
    pub synced: AtomicBool,
}

impl AttributeInstance {
    #[must_use]
    pub const fn new(base_value: f64) -> Self {
        Self {
            base_value,
            modifiers: Vec::new(),
            permanent_modifiers: Vec::new(),
            cached_value: AtomicU64::new(base_value.to_bits()),
            dirty: AtomicBool::new(true),
            updated: AtomicBool::new(false),
            // A new instance is unknown to clients, like vanilla's `replaceFrom`.
            synced: AtomicBool::new(true),
        }
    }

    /// Invalidates the cached value and queues an attribute update for the owner.
    pub fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
        self.updated.store(true, Ordering::Relaxed);
        self.synced.store(true, Ordering::Relaxed);
    }

    fn calculate_raw_value(&self) -> f64 {
        let mut value = self.base_value;

        let mut add_sum = 0.0;
        let mut mul_base = 0.0;
        let mut mul_total = 1.0;
        for m in &self.modifiers {
            match m.operation {
                ModifierOperation::Add => add_sum += m.amount,
                ModifierOperation::MultiplyBase => mul_base += m.amount,
                ModifierOperation::MultiplyTotal => mul_total *= 1.0 + m.amount,
            }
        }

        value += add_sum;
        value *= 1.0 + mul_base;
        value *= mul_total;
        value
    }

    /// Computes and caches the attribute value clamped to `attribute.min_value..=attribute.max_value`
    /// (`AttributeInstance::calculateValue` -> `Attribute::sanitizeValue`).
    pub fn sanitized_value(&self, attribute: &Attributes) -> f64 {
        if !self.dirty.load(Ordering::Relaxed) {
            return f64::from_bits(self.cached_value.load(Ordering::Relaxed));
        }

        let value = attribute.sanitize_value(self.calculate_raw_value());
        self.cached_value.store(value.to_bits(), Ordering::Relaxed);
        self.dirty.store(false, Ordering::Relaxed);

        value
    }

    pub fn value(&self) -> f64 {
        if !self.dirty.load(Ordering::Relaxed) {
            return f64::from_bits(self.cached_value.load(Ordering::Relaxed));
        }

        let mut value = self.calculate_raw_value();
        if value.is_nan() || value.is_infinite() {
            value = self.base_value;
        }

        self.cached_value.store(value.to_bits(), Ordering::Relaxed);
        self.dirty.store(false, Ordering::Relaxed);

        value
    }

    pub fn add_or_replace_modifier(&mut self, modifier: Modifier) {
        if let Some(pos) = self.modifiers.iter().position(|m| m.id == modifier.id) {
            let old = &self.modifiers[pos];
            // Unchanged modifiers do not resync.
            if old.amount.to_bits() == modifier.amount.to_bits()
                && old.operation == modifier.operation
            {
                return;
            }
            self.modifiers.remove(pos);
        }
        self.modifiers.push(modifier);
        self.mark_dirty();
    }

    pub fn add_or_replace_permanent_modifier(&mut self, modifier: Modifier) {
        if !self.permanent_modifiers.contains(&modifier.id) {
            self.permanent_modifiers.push(modifier.id.clone());
        }
        self.add_or_replace_modifier(modifier);
    }

    pub fn remove_modifier(&mut self, id: &str) {
        self.permanent_modifiers.retain(|permanent| permanent != id);
        if let Some(pos) = self.modifiers.iter().position(|m| m.id == id) {
            self.modifiers.swap_remove(pos);
            self.mark_dirty();
        }
    }

    fn pack(&self, attribute: &Attributes) -> NbtCompound {
        let mut packed = NbtCompound::new();
        packed.put_string("id", attribute.name.to_string());
        packed.put_double("base", self.base_value);
        let modifiers: Vec<NbtTag> = self
            .modifiers
            .iter()
            .filter(|modifier| self.permanent_modifiers.contains(&modifier.id))
            .map(|modifier| {
                let mut tag = NbtCompound::new();
                tag.put_string("id", modifier.id.clone());
                tag.put_double("amount", modifier.amount);
                tag.put_string("operation", modifier.operation.name().to_string());
                NbtTag::Compound(tag)
            })
            .collect();
        if !modifiers.is_empty() {
            packed.put_list("modifiers", modifiers);
        }
        packed
    }

    fn apply(&mut self, packed: &NbtCompound) {
        self.base_value = packed.get_double("base").unwrap_or(0.0);
        for modifier in packed.get_list("modifiers").unwrap_or_default() {
            let Some(modifier) = modifier.extract_compound() else {
                continue;
            };
            let (Some(id), Some(amount), Some(operation)) = (
                modifier.get_string("id"),
                modifier.get_double("amount"),
                modifier
                    .get_string("operation")
                    .and_then(ModifierOperation::from_name),
            ) else {
                continue;
            };
            self.add_or_replace_permanent_modifier(Modifier {
                id: id.to_string(),
                amount,
                operation,
            });
        }
        self.mark_dirty();
    }
}

#[must_use]
pub fn pack_attributes(living: &LivingEntity) -> Vec<NbtTag> {
    let attributes = living
        .attributes
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut packed: Vec<(u8, NbtCompound)> = attributes
        .iter()
        .filter_map(|(id, instance)| {
            attributes_by_id(*id).map(|attribute| (*id, instance.pack(attribute)))
        })
        .collect();
    packed.sort_unstable_by_key(|(id, _)| *id);
    packed
        .into_iter()
        .map(|(_, tag)| NbtTag::Compound(tag))
        .collect()
}

pub fn apply_attributes(living: &LivingEntity, packed: &[NbtTag]) {
    let mut attributes = living
        .attributes
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for packed in packed {
        let Some(packed) = packed.extract_compound() else {
            continue;
        };
        let Some(id) = packed.get_string("id") else {
            continue;
        };
        let Some(attribute) = Attributes::ALL.iter().find(|attribute| {
            attribute.name == id || attribute.name.strip_prefix("minecraft:") == Some(id)
        }) else {
            continue;
        };
        if let Some(instance) = attributes.get_mut(&attribute.id) {
            instance.apply(packed);
        }
    }
}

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
            current: living.health.load(),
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
            name: values.name.to_owned(),
            modifiers: Vec::new(),
        })
        .collect();
    (!attribute_list.is_empty()).then(|| BeUpdateAttributes {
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
            attribute_name: values.name.to_owned(),
            min_value: values.min,
            current_value: values.current,
            max_value: values.max,
        })
        .collect()
}

impl Clone for AttributeInstance {
    fn clone(&self) -> Self {
        Self {
            base_value: self.base_value,
            modifiers: self.modifiers.clone(),
            permanent_modifiers: self.permanent_modifiers.clone(),
            cached_value: AtomicU64::new(self.cached_value.load(Ordering::Relaxed)),
            dirty: AtomicBool::new(self.dirty.load(Ordering::Relaxed)),
            updated: AtomicBool::new(self.updated.load(Ordering::Relaxed)),
            synced: AtomicBool::new(self.synced.load(Ordering::Relaxed)),
        }
    }
}

/// Registry storing per-entity-type base attribute overrides.
/// Internally stores a map from `entity_type.id` -> `FxHashMap`<attribute.id, f64> for O(1) lookup.
#[derive(Default)]
pub struct AttributeRegistry {
    map: FxHashMap<u16, FxHashMap<u8, f64>>,
}

impl AttributeRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Get the base value for `attribute` for the given entity type id.
    /// If no override exists, returns `attribute.default_value`.
    #[must_use]
    pub fn get_base_value(&self, entity_type_id: u16, attribute: &Attributes) -> f64 {
        self.map
            .get(&entity_type_id)
            .and_then(|map| map.get(&attribute.id))
            .copied()
            .unwrap_or(attribute.default_value)
    }

    /// Return a vector of overrides for the given entity type id.
    /// This allows populating per-entity local attribute instances at spawn time.
    #[must_use]
    pub fn get_overrides_for_entity(&self, entity_type_id: u16) -> Option<Vec<(u8, f64)>> {
        self.map
            .get(&entity_type_id)
            .map(|m| m.iter().map(|(&k, &v)| (k, v)).collect())
    }
}

/// Builder to declaratively assemble attribute overrides for an entity type.
#[derive(Default)]
pub struct AttributeBuilder {
    entries: Vec<(Attributes, f64)>,
}

impl AttributeBuilder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn add(mut self, attribute: Attributes, base: f64) -> Self {
        self.entries.push((attribute, base));
        self
    }

    #[must_use]
    pub fn build(self) -> Vec<(Attributes, f64)> {
        self.entries
    }
}

impl AttributeRegistry {
    /// Register overrides created by an `AttributeBuilder` for `entity_type`.
    pub fn register_builder(
        &mut self,
        entity_type: &'static EntityType,
        builder: AttributeBuilder,
    ) {
        let inner = self.map.entry(entity_type.id).or_default();
        for (attr, val) in builder.build() {
            inner.insert(attr.id, val);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::attributes::Attributes;
    use pumpkin_data::entity::EntityType;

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

    #[test]
    fn player_base_attributes() {
        let speed_attr = EntityType::PLAYER
            .attributes
            .iter()
            .find(|(attr, _)| attr.id == Attributes::MOVEMENT_SPEED.id);
        assert!(speed_attr.is_some());
        let (_, base_speed) = speed_attr.unwrap();
        assert!((base_speed - 0.1).abs() < 1e-4);
    }

    #[test]
    fn sprinting_modifier_calculation() {
        let mut instance = AttributeInstance::new(0.1);
        assert!((instance.value() - 0.1).abs() < f64::EPSILON);

        let sprinting_mod = Modifier {
            id: "minecraft:sprinting".to_string(),
            amount: 0.300_000_011_920_928_96,
            operation: ModifierOperation::MultiplyTotal,
        };

        instance.add_or_replace_modifier(sprinting_mod);
        let sprinting_value = instance.value();
        // 0.1 * (1.0 + 0.30000001192092896) = 0.1300000011920929
        assert!((sprinting_value - 0.130_000_001_192_092_9).abs() < 1e-9);

        instance.remove_modifier("minecraft:sprinting");
        assert!((instance.value() - 0.1).abs() < f64::EPSILON);
    }

    #[test]
    fn attribute_modifier_operations() {
        let mut instance = AttributeInstance::new(10.0);

        // ADD: 10.0 + 2.0 + 3.0 = 15.0
        instance.add_or_replace_modifier(Modifier {
            id: "add_1".to_string(),
            amount: 2.0,
            operation: ModifierOperation::Add,
        });
        instance.add_or_replace_modifier(Modifier {
            id: "add_2".to_string(),
            amount: 3.0,
            operation: ModifierOperation::Add,
        });
        assert!((instance.value() - 15.0).abs() < f64::EPSILON);

        // MULTIPLY_BASE: 15.0 * (1.0 + 0.5 + 0.2) = 15.0 * 1.7 = 25.5
        instance.add_or_replace_modifier(Modifier {
            id: "mul_base_1".to_string(),
            amount: 0.5,
            operation: ModifierOperation::MultiplyBase,
        });
        instance.add_or_replace_modifier(Modifier {
            id: "mul_base_2".to_string(),
            amount: 0.2,
            operation: ModifierOperation::MultiplyBase,
        });
        assert!((instance.value() - 25.5).abs() < f64::EPSILON);

        // MULTIPLY_TOTAL: 25.5 * (1.0 + 0.1) * (1.0 + 0.2) = 25.5 * 1.1 * 1.2 = 33.66
        instance.add_or_replace_modifier(Modifier {
            id: "mul_total_1".to_string(),
            amount: 0.1,
            operation: ModifierOperation::MultiplyTotal,
        });
        instance.add_or_replace_modifier(Modifier {
            id: "mul_total_2".to_string(),
            amount: 0.2,
            operation: ModifierOperation::MultiplyTotal,
        });
        assert!((instance.value() - 33.66).abs() < 1e-9);
    }

    #[test]
    fn sanitized_value_clamps_to_ranged_attribute_bounds() {
        // ARMOR has bounds 0.0..=30.0
        let mut armor = AttributeInstance::new(10.0);
        armor.add_or_replace_modifier(Modifier {
            id: "overflow".to_string(),
            amount: 50.0,
            operation: ModifierOperation::Add,
        });
        assert!((armor.sanitized_value(&Attributes::ARMOR) - 30.0).abs() < f64::EPSILON);

        armor.add_or_replace_modifier(Modifier {
            id: "underflow".to_string(),
            amount: -100.0,
            operation: ModifierOperation::Add,
        });
        assert!((armor.sanitized_value(&Attributes::ARMOR) - 0.0).abs() < f64::EPSILON);

        // NaN sanitizes to min_value (RangedAttribute::sanitizeValue)
        let nan_instance = AttributeInstance::new(f64::NAN);
        assert!((nan_instance.sanitized_value(&Attributes::MAX_HEALTH) - 1.0).abs() < f64::EPSILON);
    }
}
