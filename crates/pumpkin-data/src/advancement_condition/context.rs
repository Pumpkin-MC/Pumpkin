use super::{FloatBounds, IntBounds, ItemPredicate, TagOrIdMatcher, Value};
use crate::{
    advancement_definition::ItemStackTemplate,
    data_component::DataComponent,
    data_component_impl::{
        DataComponentImpl, EnchantmentsImpl, EquipmentSlot, JukeboxPlayableImpl,
        StoredEnchantmentsImpl,
    },
    item_stack::ItemStack,
};
use pumpkin_util::identifier::Identifier;

#[derive(Clone, Debug, PartialEq)]
pub enum ContextPredicate {
    AllOf(Vec<Self>),
    AnyOf(Vec<Self>),
    Inverted(Box<Self>),
    Entity {
        target: String,
        predicate: Option<ContextEntity>,
    },
    Location {
        offset: [i32; 3],
        predicate: Option<ContextLocation>,
    },
    MatchBlock(ContextBlock),
    MatchTool(Option<StackPredicate>),
    RandomChance(f32),
    Weather {
        raining: Option<bool>,
        thundering: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextEntity(pub Vec<EntityPart>);

#[derive(Clone, Debug, PartialEq)]
pub enum EntityPart {
    Types(TagOrIdMatcher),
    VariantComponents(Vec<(crate::data_component::DataComponent, String)>),
    Location(ContextLocation),
    SteppingOn(ContextLocation),
    Equipment(Vec<EquipmentRequirement>),
    Flags(Vec<(EntityFlag, bool)>),
    Distance([Option<FloatBounds>; 5]),
    Vehicle(Box<ContextEntity>),
    Passenger(Box<ContextEntity>),
    PlayerLookingAt(Option<Box<ContextEntity>>),
    Lightning {
        blocks_set_on_fire: Option<IntBounds>,
        entity_struck: Option<Box<ContextEntity>>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum EntityFlag {
    OnGround,
    OnFire,
    Sneaking,
    Sprinting,
    Swimming,
    Flying,
    Baby,
    InWater,
    FallFlying,
}

#[derive(Clone, PartialEq)]
pub struct EquipmentRequirement {
    pub slot: EquipmentSlot,
    pub predicate: StackPredicate,
}

impl std::fmt::Debug for EquipmentRequirement {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EquipmentRequirement")
            .field("slot", &self.slot.get_slot_index())
            .field("predicate", &self.predicate)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct StackPredicate {
    item: ItemPredicate,
    components: Vec<ExactComponent>,
    partial: Vec<PartialComponent>,
}

#[derive(Clone)]
struct ExactComponent(DataComponent, Box<dyn DataComponentImpl>);

impl std::fmt::Debug for ExactComponent {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_tuple("ExactComponent")
            .field(&self.0)
            .finish()
    }
}

impl PartialEq for ExactComponent {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0 && self.1.equal(other.1.as_ref())
    }
}

impl StackPredicate {
    pub(super) const fn from_items(items: TagOrIdMatcher) -> Self {
        Self {
            item: ItemPredicate {
                items: Some(items),
                count: None,
                durability: None,
                enchantments: Vec::new(),
            },
            components: Vec::new(),
            partial: Vec::new(),
        }
    }

    pub(super) fn compile(value: &Value) -> Option<Self> {
        value.as_object()?;
        let components = optional(value, "components", |value| {
            let components = value
                .as_object()?
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let template = ItemStackTemplate::Stack {
                id: Identifier::vanilla_static("stone"),
                count: 1,
                components,
            };
            template
                .to_item_stack()
                .ok()?
                .patch
                .into_iter()
                .map(|(id, component)| Some(ExactComponent(id, component?)))
                .collect::<Option<Vec<_>>>()
        })?
        .unwrap_or_default();
        let mut base = value.clone();
        let fields = base.as_object_mut()?;
        fields.remove("components");
        let partial = optional(value, "predicates", |value| {
            value
                .as_object()?
                .iter()
                .map(|(key, value)| PartialComponent::compile(key, value))
                .collect::<Option<Vec<_>>>()
        })?
        .unwrap_or_default();
        fields.remove("predicates");
        let mut unsupported = Vec::new();
        super::compile::item_constraints(&base, "item", true, &mut unsupported);
        unsupported.is_empty().then(|| Self {
            item: ItemPredicate::from_value(&base),
            components,
            partial,
        })
    }

    #[must_use]
    pub fn matches(&self, stack: &ItemStack) -> bool {
        self.item
            .matches(stack.item.registry_key, u32::from(stack.item_count), &[])
            && self.components.iter().all(|ExactComponent(id, expected)| {
                stack
                    .get_data_component_by_id(*id)
                    .is_some_and(|actual| expected.equal(actual))
            })
            && self
                .partial
                .iter()
                .all(|predicate| predicate.matches(stack))
    }
}

#[derive(Clone, Debug, PartialEq)]
enum PartialComponent {
    JukeboxPlayable(Option<TagOrIdMatcher>),
    Enchantments {
        stored: bool,
        entries: Vec<EnchantmentRequirement>,
    },
}

#[derive(Clone, Debug, PartialEq)]
struct EnchantmentRequirement {
    enchantments: Option<TagOrIdMatcher>,
    levels: Option<IntBounds>,
}

impl PartialComponent {
    fn compile(key: &str, value: &Value) -> Option<Self> {
        let kind = key.strip_prefix("minecraft:").unwrap_or(key);
        match kind {
            "jukebox_playable" => {
                value.as_object()?;
                Some(Self::JukeboxPlayable(optional(value, "song", ids)?))
            }
            "enchantments" | "stored_enchantments" => {
                let entries = value
                    .as_array()?
                    .iter()
                    .map(|value| {
                        value.as_object()?;
                        Some(EnchantmentRequirement {
                            enchantments: optional(value, "enchantments", ids)?,
                            levels: optional(value, "levels", |value| {
                                super::compile::int_bounds(value)
                                    .then(|| IntBounds::from_value(value))
                                    .flatten()
                            })?,
                        })
                    })
                    .collect::<Option<_>>()?;
                Some(Self::Enchantments {
                    stored: kind == "stored_enchantments",
                    entries,
                })
            }
            _ => None,
        }
    }

    fn matches(&self, stack: &ItemStack) -> bool {
        match self {
            Self::JukeboxPlayable(songs) => stack
                .get_data_component::<JukeboxPlayableImpl>()
                .is_some_and(|component| {
                    songs
                        .as_ref()
                        .is_none_or(|songs| songs.matches_identifier(component.song))
                }),
            Self::Enchantments { stored, entries } => {
                let actual = if *stored {
                    stack
                        .get_data_component::<StoredEnchantmentsImpl>()
                        .map(|component| component.enchantment.as_ref())
                } else {
                    stack
                        .get_data_component::<EnchantmentsImpl>()
                        .map(|component| component.enchantment.as_ref())
                };
                actual.is_some_and(|actual| {
                    entries.iter().all(|expected| {
                        actual.iter().any(|(enchantment, level)| {
                            *level != 0
                                && expected
                                    .enchantments
                                    .as_ref()
                                    .is_none_or(|set| set.matches_identifier(enchantment.name))
                                && expected
                                    .levels
                                    .as_ref()
                                    .is_none_or(|bounds| bounds.matches(i64::from(*level)))
                        })
                    })
                })
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextLocation {
    pub position: [Option<FloatBounds>; 3],
    pub dimension: Option<String>,
    pub biomes: Option<TagOrIdMatcher>,
    pub structures: Option<TagOrIdMatcher>,
    pub smokey: Option<bool>,
    pub block: Option<ContextBlock>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextBlock {
    pub blocks: Option<TagOrIdMatcher>,
    pub properties: Vec<(String, String)>,
}

impl ContextBlock {
    fn compile(value: &Value) -> Option<Self> {
        value.as_object()?;
        if value.get("nbt").is_some_and(|value| !value.is_null()) {
            return None;
        }
        for name in ["components", "predicates"] {
            if value
                .get(name)
                .filter(|value| !value.is_null())
                .is_some_and(|value| value.as_object().is_none_or(|value| !value.is_empty()))
            {
                return None;
            }
        }
        Some(Self {
            blocks: optional(value, "blocks", ids)?,
            properties: optional(value, "state", |state| {
                state
                    .as_object()?
                    .iter()
                    .map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                    .collect()
            })?
            .unwrap_or_default(),
        })
    }
}

impl ContextPredicate {
    pub(crate) fn compile(value: &Value) -> Option<Self> {
        let kind = value
            .get("type")?
            .as_str()?
            .strip_prefix("minecraft:")
            .unwrap_or(value.get("type")?.as_str()?);
        Some(match kind {
            "all_of" => Self::AllOf(terms(value)?),
            "any_of" => Self::AnyOf(terms(value)?),
            "inverted" => Self::Inverted(Box::new(Self::compile(value.get("term")?)?)),
            "entity_properties" => Self::Entity {
                target: value.get("entity")?.as_str()?.to_owned(),
                predicate: optional(value, "predicate", ContextEntity::compile)?,
            },
            "location_check" => Self::Location {
                offset: [
                    integer_offset(value, "offsetX")?,
                    integer_offset(value, "offsetY")?,
                    integer_offset(value, "offsetZ")?,
                ],
                predicate: optional(value, "predicate", ContextLocation::compile)?,
            },
            "match_block" => Self::MatchBlock(ContextBlock::compile(value)?),
            "match_tool" => Self::MatchTool(optional(value, "predicate", StackPredicate::compile)?),
            "weather_check" => Self::Weather {
                raining: optional(value, "raining", Value::as_bool)?,
                thundering: optional(value, "thundering", Value::as_bool)?,
            },
            "random_chance" => {
                let chance = value.get("chance")?;
                let chance = chance.as_f64().or_else(|| {
                    (chance
                        .get("type")?
                        .as_str()?
                        .trim_start_matches("minecraft:")
                        == "constant")
                        .then(|| chance.get("value")?.as_f64())
                        .flatten()
                })?;
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "Vanilla constant number providers use Codec.FLOAT"
                )]
                Self::RandomChance(chance as f32)
            }
            _ => return None,
        })
    }
}

impl ContextEntity {
    pub(super) fn compile(value: &Value) -> Option<Self> {
        let mut parts = Vec::new();
        for (name, value) in value
            .as_object()?
            .iter()
            .filter(|(_, value)| !value.is_null())
        {
            parts.push(match name.strip_prefix("minecraft:").unwrap_or(name) {
                "entity_type" => EntityPart::Types(ids(value)?),
                "components" => EntityPart::VariantComponents(
                    value
                        .as_object()?
                        .iter()
                        .map(|(key, value)| {
                            let component = match key.strip_prefix("minecraft:").unwrap_or(key) {
                                "cat/variant" => DataComponent::CatVariant,
                                "wolf/variant" => DataComponent::WolfVariant,
                                "frog/variant" => DataComponent::FrogVariant,
                                _ => return None,
                            };
                            Some((component, value.as_str()?.to_owned()))
                        })
                        .collect::<Option<_>>()?,
                ),
                "location" => EntityPart::Location(ContextLocation::compile(value)?),
                "stepping_on" => EntityPart::SteppingOn(ContextLocation::compile(value)?),
                "equipment" => EntityPart::Equipment(equipment(value)?),
                "flags" => EntityPart::Flags(flags(value)?),
                "distance" => EntityPart::Distance(distance_bounds(value)?),
                "vehicle" => EntityPart::Vehicle(Box::new(Self::compile(value)?)),
                "passenger" => EntityPart::Passenger(Box::new(Self::compile(value)?)),
                "type_specific/lightning" => {
                    value.as_object()?;
                    EntityPart::Lightning {
                        blocks_set_on_fire: optional(value, "blocks_set_on_fire", |value| {
                            super::compile::int_bounds(value)
                                .then(|| IntBounds::from_value(value))
                                .flatten()
                        })?,
                        entity_struck: optional(value, "entity_struck", |value| {
                            Self::compile(value).map(Box::new)
                        })?,
                    }
                }
                "type_specific/player" => {
                    let fields = value.as_object()?;
                    if fields
                        .iter()
                        .any(|(name, value)| name != "looking_at" && !value.is_null())
                    {
                        return None;
                    }
                    EntityPart::PlayerLookingAt(optional(value, "looking_at", |value| {
                        Self::compile(value).map(Box::new)
                    })?)
                }
                _ => return None,
            });
        }
        Some(Self(parts))
    }
}

impl ContextLocation {
    pub(super) fn compile(value: &Value) -> Option<Self> {
        value.as_object()?;
        for name in ["light", "fluid", "can_see_sky"] {
            if value.get(name).is_some_and(|value| !value.is_null()) {
                return None;
            }
        }
        let mut position = [None, None, None];
        if let Some(bounds) = value.get("position").filter(|value| !value.is_null()) {
            bounds.as_object()?;
            for (index, axis) in ["x", "y", "z"].iter().enumerate() {
                position[index] = optional(bounds, axis, double_bounds)?;
            }
        }
        Some(Self {
            position,
            dimension: optional(value, "dimension", |value| {
                value.as_str().map(str::to_owned)
            })?,
            biomes: optional(value, "biomes", ids)?,
            structures: optional(value, "structures", ids)?,
            smokey: optional(value, "smokey", Value::as_bool)?,
            block: optional(value, "block", ContextBlock::compile)?,
        })
    }
}

fn terms(value: &Value) -> Option<Vec<ContextPredicate>> {
    value
        .get("terms")?
        .as_array()?
        .iter()
        .map(ContextPredicate::compile)
        .collect()
}

fn integer_offset(value: &Value, name: &str) -> Option<i32> {
    optional(value, name, |value| i32::try_from(value.as_i64()?).ok())
        .map(|value| value.unwrap_or(0))
}

pub(super) fn optional<T>(
    value: &Value,
    name: &str,
    decode: impl FnOnce(&Value) -> Option<T>,
) -> Option<Option<T>> {
    value
        .get(name)
        .filter(|value| !value.is_null())
        .map_or(Some(None), |value| decode(value).map(Some))
}

pub(super) fn ids(value: &Value) -> Option<TagOrIdMatcher> {
    if super::compile::resolved_ids(value) {
        TagOrIdMatcher::from_value(value)
    } else {
        None
    }
}

fn equipment(value: &Value) -> Option<Vec<EquipmentRequirement>> {
    value.as_object()?;
    let mut result = Vec::new();
    for name in [
        "head", "chest", "legs", "feet", "body", "saddle", "mainhand", "offhand",
    ] {
        if let Some(item) = value.get(name).filter(|value| !value.is_null()) {
            result.push(EquipmentRequirement {
                slot: EquipmentSlot::get_from_name(name)?.clone(),
                predicate: StackPredicate::compile(item)?,
            });
        }
    }
    Some(result)
}

pub(super) fn distance_bounds(value: &Value) -> Option<[Option<FloatBounds>; 5]> {
    value.as_object()?;
    let mut bounds = [None, None, None, None, None];
    for (index, axis) in ["x", "y", "z", "horizontal", "absolute"].iter().enumerate() {
        bounds[index] = optional(value, axis, double_bounds)?;
    }
    Some(bounds)
}

pub(super) fn double_bounds(value: &Value) -> Option<FloatBounds> {
    if let Some(value) = value.as_f64() {
        return Some(FloatBounds {
            min: Some(value),
            max: Some(value),
        });
    }
    value.as_object()?;
    let min = optional(value, "min", Value::as_f64)?;
    let max = optional(value, "max", Value::as_f64)?;
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return None;
    }
    Some(FloatBounds { min, max })
}

fn flags(value: &Value) -> Option<Vec<(EntityFlag, bool)>> {
    value.as_object()?;
    let mut flags = Vec::new();
    for (name, flag) in [
        ("is_on_ground", EntityFlag::OnGround),
        ("is_on_fire", EntityFlag::OnFire),
        ("is_sneaking", EntityFlag::Sneaking),
        ("is_sprinting", EntityFlag::Sprinting),
        ("is_swimming", EntityFlag::Swimming),
        ("is_flying", EntityFlag::Flying),
        ("is_baby", EntityFlag::Baby),
        ("is_in_water", EntityFlag::InWater),
        ("is_fall_flying", EntityFlag::FallFlying),
    ] {
        if let Some(expected) = optional(value, name, Value::as_bool)? {
            flags.push((flag, expected));
        }
    }
    Some(flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{data_component_impl::DamageImpl, enchantment::Enchantment, item::Item};
    use serde_json::json;

    #[test]
    fn exact_and_partial_components_both_constrain_the_item() -> Result<(), String> {
        let condition = StackPredicate::compile(&json!({
            "items":"minecraft:diamond_pickaxe",
            "components":{"minecraft:damage":0},
            "predicates":{"minecraft:enchantments":[
                {"enchantments":"minecraft:silk_touch","levels":{"min":1,"max":1}}
            ]}
        }))
        .ok_or("could not compile components")?;

        let mut stack = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
        assert!(!condition.matches(&stack));
        stack.set_data_component(EnchantmentsImpl {
            enchantment: vec![(&Enchantment::SILK_TOUCH, 2)].into(),
        });
        assert!(!condition.matches(&stack));
        stack.set_data_component(EnchantmentsImpl {
            enchantment: vec![(&Enchantment::SILK_TOUCH, 1)].into(),
        });
        assert!(condition.matches(&stack));
        stack.set_data_component(DamageImpl { damage: 1 });
        assert!(!condition.matches(&stack));
        Ok(())
    }

    #[test]
    fn jukebox_predicate_requires_the_component() -> Result<(), String> {
        let condition = StackPredicate::compile(&json!({
            "predicates":{"minecraft:jukebox_playable":{}}
        }))
        .ok_or("could not compile jukebox predicate")?;
        assert!(condition.matches(&ItemStack::new(1, &Item::MUSIC_DISC_CAT)));
        assert!(!condition.matches(&ItemStack::new(1, &Item::STONE)));
        Ok(())
    }
}
