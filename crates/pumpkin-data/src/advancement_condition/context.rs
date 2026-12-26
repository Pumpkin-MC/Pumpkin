mod player;
pub use player::{ContextPlayer, PlayerAdvancementPredicate};

use super::{FloatBounds, IntBounds, ItemPredicate, MobEffectsPredicate, TagOrIdMatcher, Value};
use crate::{
    advancement_definition::ItemStackTemplate,
    data_component::DataComponent,
    data_component_impl::{
        DamageImpl, DataComponentImpl, EnchantmentsImpl, EquipmentSlot, JukeboxPlayableImpl,
        PotionContentsImpl, StoredEnchantmentsImpl,
    },
    item_stack::ItemStack,
    potion::{Effect, Potion},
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
    Constant(bool),
    EnchantmentActive(bool),
    Time {
        clock: Option<Identifier>,
        period: Option<i64>,
        bounds: IntBounds,
    },
    Loot(pumpkin_util::loot_table::DynamicLootCondition),
    Reference(Identifier),
    DamageSource(Option<super::DamageSourceContextPredicate>),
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
    Slots(Vec<SlotRequirement>),
    Flags(Vec<(EntityFlag, bool)>),
    Distance([Option<FloatBounds>; 5]),
    Vehicle(Box<ContextEntity>),
    Passenger(Box<ContextEntity>),
    Player(ContextPlayer),
    PlayerLookingAt(Option<Box<ContextEntity>>),
    Lightning {
        blocks_set_on_fire: Option<IntBounds>,
        entity_struck: Option<Box<ContextEntity>>,
    },
    CubeMob {
        size: Option<IntBounds>,
    },
    Sheep {
        sheared: Option<bool>,
    },
    Raider {
        has_raid: Option<bool>,
        is_captain: Option<bool>,
    },
    PeriodicTick(i64),
    Movement([Option<FloatBounds>; 7]),
    MovementAffectedBy(ContextLocation),
    TargetedEntity(Box<ContextEntity>),
    Team(String),
    Effects(MobEffectsPredicate),
    EntityTags {
        any_of: Option<Vec<String>>,
        all_of: Option<Vec<String>>,
        none_of: Option<Vec<String>>,
    },
    FishingHook,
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

#[derive(Clone, Debug, PartialEq)]
pub struct SlotRequirement {
    pub slots: &'static [usize],
    pub predicate: StackPredicate,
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
    pub(super) const fn from_item(item: ItemPredicate) -> Self {
        Self {
            item,
            components: Vec::new(),
            partial: Vec::new(),
        }
    }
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

    pub fn compile(value: &Value) -> Option<Self> {
        validate_keys(value, &["items", "count", "components", "predicates"])?;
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
        fields.retain(|name, _| matches!(name.as_str(), "items" | "count"));
        let partial = optional(value, "predicates", |value| {
            value
                .as_object()?
                .iter()
                .map(|(key, value)| PartialComponent::compile(key, value))
                .collect::<Option<Vec<_>>>()
        })?
        .unwrap_or_default();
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
    Potion(PotionPredicate),
    Damage {
        damage: Option<IntBounds>,
        durability: Option<IntBounds>,
    },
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
            "potion_contents" => Some(Self::Potion(PotionPredicate::compile(value)?)),
            "damage" => {
                validate_keys(value, &["damage", "durability"])?;
                Some(Self::Damage {
                    damage: optional(value, "damage", component_int_bounds)?,
                    durability: optional(value, "durability", component_int_bounds)?,
                })
            }
            "jukebox_playable" => {
                validate_keys(value, &["song"])?;
                Some(Self::JukeboxPlayable(optional(value, "song", ids)?))
            }
            "enchantments" | "stored_enchantments" => {
                let entries = value
                    .as_array()?
                    .iter()
                    .map(|value| {
                        validate_keys(value, &["enchantments", "levels"])?;
                        Some(EnchantmentRequirement {
                            enchantments: optional(value, "enchantments", ids)?,
                            levels: optional(value, "levels", component_int_bounds)?,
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
            Self::Potion(predicate) => stack
                .get_data_component::<PotionContentsImpl>()
                .is_some_and(|component| predicate.matches(component)),
            Self::Damage { damage, durability } => stack
                .get_data_component::<DamageImpl>()
                .is_some_and(|component| {
                    let current = i64::from(component.damage);
                    let remaining = i64::from(stack.get_max_damage().unwrap_or_default()) - current;
                    damage.as_ref().is_none_or(|bounds| bounds.matches(current))
                        && durability
                            .as_ref()
                            .is_none_or(|bounds| bounds.matches(remaining))
                }),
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
pub struct PotionPredicate {
    potions: Option<TagOrIdMatcher>,
    effects: Option<PotionEffectCollection>,
}

impl PotionPredicate {
    pub fn compile(value: &Value) -> Option<Self> {
        validate_keys(value, &["potions", "effects"])?;
        Some(Self {
            potions: optional(value, "potions", ids)?,
            effects: optional(value, "effects", PotionEffectCollection::compile)?,
        })
    }

    #[must_use]
    pub fn matches(&self, component: &PotionContentsImpl) -> bool {
        let potion = component
            .potion_id
            .and_then(|id| u8::try_from(id).ok())
            .and_then(Potion::from_id);
        if self.potions.as_ref().is_some_and(|expected| {
            !potion.is_some_and(|potion| expected.matches_identifier(potion.name))
        }) {
            return false;
        }
        let Some(expected) = &self.effects else {
            return true;
        };
        let mut effects = potion.map_or_else(Vec::new, |potion| potion.effects.to_vec());
        for effect in &component.custom_effects {
            let Some(effect_type) =
                crate::effect::StatusEffect::from_minecraft_name(&effect.effect_id)
            else {
                return false;
            };
            let Ok(amplifier) = u8::try_from(effect.amplifier) else {
                return false;
            };
            effects.push(Effect {
                effect_type,
                duration: effect.duration,
                amplifier,
                ambient: effect.ambient,
                show_particles: effect.show_particles,
                show_icon: effect.show_icon,
                blend: false,
            });
        }
        expected.matches(&effects)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PotionEffectCollection {
    contains: Vec<MobEffectsPredicate>,
    counts: Vec<(MobEffectsPredicate, IntBounds)>,
    size: Option<IntBounds>,
}

impl PotionEffectCollection {
    fn compile(value: &Value) -> Option<Self> {
        let effect = |value: &Value| {
            value.as_object()?.values().try_for_each(|instance| {
                validate_keys(instance, &["duration", "amplifier", "ambient", "visible"])?;
                optional(instance, "duration", component_int_bounds)?;
                optional(instance, "amplifier", component_int_bounds)?;
                optional(instance, "ambient", Value::as_bool)?;
                optional(instance, "visible", Value::as_bool)?;
                Some(())
            })?;
            Some(MobEffectsPredicate::from_value(value))
        };
        validate_keys(value, &["contains", "count", "size"])?;
        Some(Self {
            contains: optional(value, "contains", |value| {
                value.as_array()?.iter().map(effect).collect::<Option<_>>()
            })?
            .unwrap_or_default(),
            counts: optional(value, "count", |value| {
                value
                    .as_array()?
                    .iter()
                    .map(|value| {
                        validate_keys(value, &["test", "count"])?;
                        Some((
                            effect(value.get("test")?)?,
                            component_int_bounds(value.get("count")?)?,
                        ))
                    })
                    .collect::<Option<_>>()
            })?
            .unwrap_or_default(),
            size: optional(value, "size", component_int_bounds)?,
        })
    }

    fn matches(&self, values: &[Effect]) -> bool {
        self.size
            .as_ref()
            .is_none_or(|bounds| i64::try_from(values.len()).is_ok_and(|size| bounds.matches(size)))
            && self
                .contains
                .iter()
                .all(|predicate| values.iter().any(|value| predicate.matches_effect(value)))
            && self.counts.iter().all(|(predicate, bounds)| {
                let count = values
                    .iter()
                    .filter(|value| predicate.matches_effect(value))
                    .count();
                i64::try_from(count).is_ok_and(|count| bounds.matches(count))
            })
    }
}

fn component_int_bounds(value: &Value) -> Option<IntBounds> {
    if !super::compile::int_bounds(value) {
        return None;
    }
    if value.is_object() {
        validate_keys(value, &["min", "max"])?;
    }
    let bounds = IntBounds::from_value(value)?;
    for value in [bounds.min, bounds.max].into_iter().flatten() {
        i32::try_from(value).ok()?;
    }
    Some(bounds)
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextLocation {
    pub position: [Option<FloatBounds>; 3],
    pub dimension: Option<String>,
    pub biomes: Option<TagOrIdMatcher>,
    pub structures: Option<TagOrIdMatcher>,
    pub smokey: Option<bool>,
    pub block: Option<ContextBlock>,
    pub light: Option<IntBounds>,
    pub can_see_sky: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContextBlock {
    pub blocks: Option<TagOrIdMatcher>,
    pub properties: Vec<(String, String)>,
}

impl ContextBlock {
    pub(super) fn compile(value: &Value, match_block: bool) -> Option<Self> {
        if match_block {
            validate_keys(
                value,
                &[
                    "type",
                    "condition",
                    "blocks",
                    "state",
                    "nbt",
                    "components",
                    "predicates",
                ],
            )?;
        } else {
            validate_keys(
                value,
                &["blocks", "state", "nbt", "components", "predicates"],
            )?;
        }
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
    #[must_use]
    pub fn validate_references<'a>(
        &self,
        lookup: &impl Fn(&Identifier) -> Option<std::borrow::Cow<'a, Self>>,
    ) -> bool {
        const MAX_PREDICATE_WORK: usize = 65_536;

        fn visit<'a>(
            predicate: &ContextPredicate,
            lookup: &impl Fn(&Identifier) -> Option<std::borrow::Cow<'a, ContextPredicate>>,
            active: &mut Vec<Identifier>,
            validated: &mut std::collections::HashMap<Identifier, (usize, usize)>,
        ) -> Option<(usize, usize)> {
            let (height, work) = match predicate {
                ContextPredicate::Reference(id) => {
                    if active.len() >= 64 || active.contains(id) {
                        return None;
                    }
                    if let Some(&(height, work)) = validated.get(id) {
                        return (active.len() + height <= 64).then_some((height, work));
                    }
                    let predicate = lookup(id)?;
                    active.push(id.clone());
                    let result = visit(predicate.as_ref(), lookup, active, validated);
                    active.pop();
                    let (height, work) = result?;
                    let result = (height + 1, work.checked_add(1)?);
                    validated.insert(id.clone(), result);
                    result
                }
                ContextPredicate::AllOf(terms) | ContextPredicate::AnyOf(terms) => {
                    let mut height = 0;
                    let mut work = 1usize;
                    for term in terms {
                        let (term_height, term_work) = visit(term, lookup, active, validated)?;
                        height = height.max(term_height);
                        work = work.checked_add(term_work)?;
                        if work > MAX_PREDICATE_WORK {
                            return None;
                        }
                    }
                    (height, work)
                }
                ContextPredicate::Inverted(term) => {
                    let (height, work) = visit(term, lookup, active, validated)?;
                    (height, work.checked_add(1)?)
                }
                _ => (0, 1),
            };
            (work <= MAX_PREDICATE_WORK).then_some((height, work))
        }
        visit(
            self,
            lookup,
            &mut Vec::new(),
            &mut std::collections::HashMap::new(),
        )
        .is_some()
    }

    #[must_use]
    pub fn compile(value: &Value) -> Option<Self> {
        if let Some(name) = value.as_str() {
            return Some(Self::Reference(Identifier::parse(name).ok()?));
        }
        if let Some(terms) = value.as_array() {
            return Some(Self::AllOf(
                terms.iter().map(Self::compile).collect::<Option<_>>()?,
            ));
        }
        let kind = value
            .get("type")
            .or_else(|| value.get("condition"))?
            .as_str()?
            .strip_prefix("minecraft:")
            .unwrap_or(
                value
                    .get("type")
                    .or_else(|| value.get("condition"))?
                    .as_str()?,
            );
        Some(match kind {
            "all_of" => {
                validate_keys(value, &["type", "condition", "terms"])?;
                Self::AllOf(terms(value)?)
            }
            "any_of" => {
                validate_keys(value, &["type", "condition", "terms"])?;
                Self::AnyOf(terms(value)?)
            }
            "inverted" => {
                validate_keys(value, &["type", "condition", "term"])?;
                Self::Inverted(Box::new(Self::compile(value.get("term")?)?))
            }
            "reference" => {
                validate_keys(value, &["type", "condition", "name"])?;
                Self::Reference(Identifier::parse(value.get("name")?.as_str()?).ok()?)
            }
            "entity_properties" => {
                validate_keys(value, &["type", "condition", "entity", "predicate"])?;
                let target = value.get("entity")?.as_str()?;
                if !matches!(
                    target,
                    "this"
                        | "attacker"
                        | "direct_attacker"
                        | "attacking_player"
                        | "target_entity"
                        | "interacting_entity"
                ) {
                    return None;
                }
                Self::Entity {
                    target: target.to_owned(),
                    predicate: optional(value, "predicate", ContextEntity::compile)?,
                }
            }
            "location_check" => {
                validate_keys(
                    value,
                    &[
                        "type",
                        "condition",
                        "offsetX",
                        "offsetY",
                        "offsetZ",
                        "predicate",
                    ],
                )?;
                Self::Location {
                    offset: [
                        integer_offset(value, "offsetX")?,
                        integer_offset(value, "offsetY")?,
                        integer_offset(value, "offsetZ")?,
                    ],
                    predicate: optional(value, "predicate", ContextLocation::compile)?,
                }
            }
            "match_block" => Self::MatchBlock(ContextBlock::compile(value, true)?),
            "match_tool" => {
                validate_keys(value, &["type", "condition", "predicate"])?;
                Self::MatchTool(optional(value, "predicate", StackPredicate::compile)?)
            }
            "weather_check" => {
                validate_keys(value, &["type", "condition", "raining", "thundering"])?;
                Self::Weather {
                    raining: optional(value, "raining", Value::as_bool)?,
                    thundering: optional(value, "thundering", Value::as_bool)?,
                }
            }
            "random_chance" => {
                validate_keys(value, &["type", "condition", "chance"])?;
                let chance = value.get("chance")?;
                if chance
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| {
                        matches!(kind, "enchantment_level" | "minecraft:enchantment_level")
                    })
                {
                    let amount = chance.get("amount")?;
                    if !amount.is_number() {
                        if amount
                            .get("type")
                            .and_then(Value::as_str)
                            .is_some_and(|kind| kind != "linear" && kind != "minecraft:linear")
                        {
                            return None;
                        }
                        amount.get("base")?.as_f64()?;
                        amount.get("per_level_above_first")?.as_f64()?;
                    }
                    return Some(Self::Loot(
                        pumpkin_util::loot_table::parser::parse_condition(value)?,
                    ));
                }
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
            "enchantment_active_check" => {
                validate_keys(value, &["type", "condition", "active"])?;
                Self::EnchantmentActive(value.get("active")?.as_bool()?)
            }
            "int_value_check" => {
                validate_keys(value, &["type", "condition", "value", "test"])?;
                let number = constant_number(value.get("value")?)?.as_i64()?;
                i32::try_from(number).ok()?;
                let bounds = component_int_bounds(&constant_bounds(value.get("test")?)?)?;
                Self::Constant(bounds.matches(number))
            }
            "float_value_check" => {
                validate_keys(value, &["type", "condition", "value", "test"])?;
                let number = codec_float(constant_number(value.get("value")?)?.as_f64()?);
                let bounds = double_bounds(&constant_bounds(value.get("test")?)?)?;
                Self::Constant(
                    FloatBounds {
                        min: bounds.min.map(codec_float),
                        max: bounds.max.map(codec_float),
                    }
                    .matches(number),
                )
            }
            "time_check" => {
                validate_keys(value, &["type", "condition", "clock", "period", "value"])?;
                let period = optional(value, "period", Value::as_i64)?;
                if period == Some(0) {
                    return None;
                }
                Self::Time {
                    clock: optional(value, "clock", |value| {
                        Identifier::parse(value.as_str()?).ok()
                    })?,
                    period,
                    bounds: component_int_bounds(&constant_bounds(value.get("value")?)?)?,
                }
            }
            "random_chance_with_enchanted_bonus" => {
                validate_keys(
                    value,
                    &[
                        "type",
                        "condition",
                        "enchantment",
                        "unenchanted_chance",
                        "enchanted_chance",
                    ],
                )?;
                crate::enchantment::Enchantment::from_name(
                    value
                        .get("enchantment")?
                        .as_str()?
                        .strip_prefix("minecraft:")
                        .unwrap_or(value.get("enchantment")?.as_str()?),
                )?;
                value.get("unenchanted_chance")?.as_f64()?;
                let chance = value.get("enchanted_chance")?;
                if !chance.is_number() {
                    if chance
                        .get("type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind != "linear" && kind != "minecraft:linear")
                    {
                        return None;
                    }
                    chance.get("base")?.as_f64()?;
                    chance.get("per_level_above_first")?.as_f64()?;
                }
                Self::Loot(pumpkin_util::loot_table::parser::parse_condition(value)?)
            }
            "damage_source_properties" => {
                validate_keys(value, &["type", "condition", "predicate"])?;
                Self::DamageSource(optional(
                    value,
                    "predicate",
                    super::DamageSourceContextPredicate::compile,
                )?)
            }
            "survives_explosion" | "killed_by_player" => {
                validate_keys(value, &["type", "condition"])?;
                Self::Loot(pumpkin_util::loot_table::parser::parse_condition(value)?)
            }
            "value_check" => {
                validate_keys(value, &["type", "condition", "value", "range"])?;
                double_bounds(value.get("range")?)?;
                Self::Loot(pumpkin_util::loot_table::parser::parse_condition(value)?)
            }
            "table_bonus" => {
                validate_keys(value, &["type", "condition", "enchantment", "chances"])?;
                crate::enchantment::Enchantment::from_name(
                    value
                        .get("enchantment")?
                        .as_str()?
                        .strip_prefix("minecraft:")
                        .unwrap_or(value.get("enchantment")?.as_str()?),
                )?;
                let chances = value.get("chances")?.as_array()?;
                if chances.is_empty() || !chances.iter().all(Value::is_number) {
                    return None;
                }
                Self::Loot(pumpkin_util::loot_table::parser::parse_condition(value)?)
            }
            _ => return None,
        })
    }
}

impl ContextEntity {
    pub fn compile(value: &Value) -> Option<Self> {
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
                                "sheep/color" => DataComponent::SheepColor,
                                "chicken/variant" => DataComponent::ChickenVariant,
                                "mooshroom/variant" => DataComponent::MooshroomVariant,
                                _ => return None,
                            };
                            Some((component, value.as_str()?.to_owned()))
                        })
                        .collect::<Option<_>>()?,
                ),
                "location" => EntityPart::Location(ContextLocation::compile(value)?),
                "stepping_on" => EntityPart::SteppingOn(ContextLocation::compile(value)?),
                "equipment" => EntityPart::Equipment(equipment(value)?),
                "slots" => EntityPart::Slots(
                    value
                        .as_object()?
                        .iter()
                        .map(|(name, value)| {
                            Some(SlotRequirement {
                                slots: crate::slot_ranges::get_slot_range(name)?,
                                predicate: StackPredicate::compile(value)?,
                            })
                        })
                        .collect::<Option<_>>()?,
                ),
                "flags" => EntityPart::Flags(flags(value)?),
                "distance" => EntityPart::Distance(distance_bounds(value)?),
                "vehicle" => EntityPart::Vehicle(Box::new(Self::compile(value)?)),
                "passenger" => EntityPart::Passenger(Box::new(Self::compile(value)?)),
                "type_specific/lightning" => {
                    validate_keys(value, &["blocks_set_on_fire", "entity_struck"])?;
                    EntityPart::Lightning {
                        blocks_set_on_fire: optional(
                            value,
                            "blocks_set_on_fire",
                            component_int_bounds,
                        )?,
                        entity_struck: optional(value, "entity_struck", |value| {
                            Self::compile(value).map(Box::new)
                        })?,
                    }
                }
                "type_specific/cube_mob" => {
                    validate_keys(value, &["size"])?;
                    EntityPart::CubeMob {
                        size: optional(value, "size", component_int_bounds)?,
                    }
                }
                "type_specific/sheep" => {
                    validate_keys(value, &["sheared"])?;
                    EntityPart::Sheep {
                        sheared: optional(value, "sheared", Value::as_bool)?,
                    }
                }
                "type_specific/raider" => {
                    validate_keys(value, &["has_raid", "is_captain"])?;
                    EntityPart::Raider {
                        has_raid: optional(value, "has_raid", Value::as_bool)?,
                        is_captain: optional(value, "is_captain", Value::as_bool)?,
                    }
                }
                "type_specific/player" => EntityPart::Player(ContextPlayer::compile(value)?),
                "type_specific/fishing_hook" => {
                    validate_keys(value, &["in_open_water"])?;
                    if value
                        .get("in_open_water")
                        .is_some_and(|value| !value.is_null())
                    {
                        return None;
                    }
                    EntityPart::FishingHook
                }
                "periodic_tick" => {
                    let period = value.as_i64()?;
                    if period <= 0 || period > i64::from(i32::MAX) {
                        return None;
                    }
                    EntityPart::PeriodicTick(period)
                }
                "movement" => EntityPart::Movement(movement_bounds(value)?),
                "movement_affected_by" => {
                    EntityPart::MovementAffectedBy(ContextLocation::compile(value)?)
                }
                "targeted_entity" => EntityPart::TargetedEntity(Box::new(Self::compile(value)?)),
                "team" => EntityPart::Team(value.as_str()?.to_owned()),
                "effects" => EntityPart::Effects(mob_effects(value)?),
                "entity_tags" => {
                    validate_keys(value, &["any_of", "all_of", "none_of"])?;
                    let tags = |name| {
                        optional(value, name, |value| {
                            value
                                .as_array()?
                                .iter()
                                .map(|tag| tag.as_str().map(str::to_owned))
                                .collect()
                        })
                    };
                    EntityPart::EntityTags {
                        any_of: tags("any_of")?,
                        all_of: tags("all_of")?,
                        none_of: tags("none_of")?,
                    }
                }
                _ => return None,
            });
        }
        Some(Self(parts))
    }
}

impl ContextLocation {
    pub const fn requires_world(&self) -> bool {
        self.dimension.is_some()
            || self.biomes.is_some()
            || self.structures.is_some()
            || self.smokey.is_some()
            || self.block.is_some()
            || self.light.is_some()
            || self.can_see_sky.is_some()
    }

    pub fn matches_position(&self, position: [f64; 3]) -> bool {
        self.position
            .iter()
            .zip(position)
            .all(|(bounds, actual)| bounds.as_ref().is_none_or(|bounds| bounds.matches(actual)))
    }

    pub fn compile(value: &Value) -> Option<Self> {
        validate_keys(
            value,
            &[
                "position",
                "biomes",
                "structures",
                "dimension",
                "smokey",
                "light",
                "block",
                "fluid",
                "can_see_sky",
            ],
        )?;
        if value.get("fluid").is_some_and(|value| !value.is_null()) {
            return None;
        }
        let mut position = [None, None, None];
        if let Some(bounds) = value.get("position").filter(|value| !value.is_null()) {
            let axes = ["x", "y", "z"];
            validate_keys(bounds, &axes)?;
            for (index, axis) in axes.iter().enumerate() {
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
            block: optional(value, "block", |value| ContextBlock::compile(value, false))?,
            light: optional(value, "light", |value| {
                validate_keys(value, &["light"])?;
                Some(
                    optional(value, "light", component_int_bounds)?.unwrap_or(IntBounds {
                        min: None,
                        max: None,
                    }),
                )
            })?,
            can_see_sky: optional(value, "can_see_sky", Value::as_bool)?,
        })
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "FloatValueCheck and its constant bounds use Codec.FLOAT"
)]
fn codec_float(value: f64) -> f64 {
    f64::from(value as f32)
}

fn constant_bounds(value: &Value) -> Option<Value> {
    if let Some(number) = constant_number(value) {
        return Some(number.clone());
    }
    validate_keys(value, &["min", "max"])?;
    let mut result = serde_json::Map::new();
    for key in ["min", "max"] {
        if let Some(value) = value.get(key).filter(|value| !value.is_null()) {
            result.insert(key.to_owned(), constant_number(value)?.clone());
        }
    }
    Some(Value::Object(result))
}

fn constant_number(value: &Value) -> Option<&Value> {
    if value.is_number() {
        return Some(value);
    }
    let kind = value.get("type")?.as_str()?;
    matches!(kind, "constant" | "minecraft:constant")
        .then(|| value.get("value"))
        .flatten()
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

pub(super) fn validate_keys(value: &Value, allowed: &[&str]) -> Option<()> {
    value
        .as_object()?
        .keys()
        .all(|key| allowed.contains(&key.as_str()))
        .then_some(())
}

pub(super) fn ids(value: &Value) -> Option<TagOrIdMatcher> {
    if super::compile::resolved_ids(value) {
        TagOrIdMatcher::from_value(value)
    } else {
        None
    }
}

fn equipment(value: &Value) -> Option<Vec<EquipmentRequirement>> {
    let slots = [
        "head", "chest", "legs", "feet", "body", "saddle", "mainhand", "offhand",
    ];
    validate_keys(value, &slots)?;
    let mut result = Vec::new();
    for name in slots {
        if let Some(item) = value.get(name).filter(|value| !value.is_null()) {
            result.push(EquipmentRequirement {
                slot: EquipmentSlot::get_from_name(name)?.clone(),
                predicate: StackPredicate::compile(item)?,
            });
        }
    }
    Some(result)
}

fn movement_bounds(value: &Value) -> Option<[Option<FloatBounds>; 7]> {
    let axes = [
        "x",
        "y",
        "z",
        "speed",
        "horizontal_speed",
        "vertical_speed",
        "fall_distance",
    ];
    validate_keys(value, &axes)?;
    let mut bounds = [None, None, None, None, None, None, None];
    for (index, axis) in axes.iter().enumerate() {
        bounds[index] = optional(value, axis, double_bounds)?;
    }
    Some(bounds)
}

fn mob_effects(value: &Value) -> Option<MobEffectsPredicate> {
    for (effect, fields) in value.as_object()? {
        let name = effect.strip_prefix("minecraft:").unwrap_or(effect);
        crate::effect::StatusEffect::from_name(name)?;
        validate_keys(fields, &["amplifier", "duration", "ambient", "visible"])?;
        for name in ["amplifier", "duration"] {
            if fields.get(name).is_some_and(|value| !value.is_null()) {
                component_int_bounds(fields.get(name)?)?;
            }
        }
        for name in ["ambient", "visible"] {
            if fields.get(name).is_some_and(|value| !value.is_null()) {
                fields.get(name)?.as_bool()?;
            }
        }
    }
    Some(MobEffectsPredicate::from_value(value))
}

pub(super) fn distance_bounds(value: &Value) -> Option<[Option<FloatBounds>; 5]> {
    let axes = ["x", "y", "z", "horizontal", "absolute"];
    validate_keys(value, &axes)?;
    let mut bounds = [None, None, None, None, None];
    for (index, axis) in axes.iter().enumerate() {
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
    validate_keys(value, &["min", "max"])?;
    let min = optional(value, "min", Value::as_f64)?;
    let max = optional(value, "max", Value::as_f64)?;
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return None;
    }
    Some(FloatBounds { min, max })
}

fn flags(value: &Value) -> Option<Vec<(EntityFlag, bool)>> {
    let known_flags = [
        ("is_on_ground", EntityFlag::OnGround),
        ("is_on_fire", EntityFlag::OnFire),
        ("is_sneaking", EntityFlag::Sneaking),
        ("is_sprinting", EntityFlag::Sprinting),
        ("is_swimming", EntityFlag::Swimming),
        ("is_flying", EntityFlag::Flying),
        ("is_baby", EntityFlag::Baby),
        ("is_in_water", EntityFlag::InWater),
        ("is_fall_flying", EntityFlag::FallFlying),
    ];
    let fields = value.as_object()?;
    if fields
        .keys()
        .any(|key| !known_flags.iter().any(|(name, _)| key == name))
    {
        return None;
    }
    let mut flags = Vec::new();
    for (name, flag) in known_flags {
        if let Some(expected) = optional(value, name, Value::as_bool)? {
            flags.push((flag, expected));
        }
    }
    Some(flags)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        data_component_impl::{DamageImpl, StatusEffectInstance},
        enchantment::Enchantment,
        item::Item,
    };
    use serde_json::json;

    #[test]
    fn potion_component_checks_holder_and_effect_collection() -> Result<(), String> {
        let predicate = StackPredicate::compile(&json!({
            "items": "minecraft:potion",
            "predicates": {"minecraft:potion_contents": {
                "potions": ["minecraft:swiftness", "minecraft:long_swiftness"],
                "effects": {"contains": [{"minecraft:speed":{"duration":{"max":3600}}}],
                            "count": [{"test":{"minecraft:speed":{}},"count":1}],
                            "size":1}
            }}
        }))
        .ok_or("missing potion component predicate")?;
        let mut stack = ItemStack::new(1, &Item::POTION);
        assert!(!predicate.matches(&stack));
        for (potion, expected) in [(Potion::SWIFTNESS, true), (Potion::LONG_SWIFTNESS, false)] {
            stack.set_data_component(PotionContentsImpl {
                potion_id: Some(i32::from(potion.id)),
                custom_color: None,
                custom_effects: Vec::new(),
                custom_name: None,
            });
            assert_eq!(predicate.matches(&stack), expected);
        }
        Ok(())
    }

    #[test]
    fn potion_effect_collections_match_each_effect_instance() -> Result<(), String> {
        let contains = StackPredicate::compile(&json!({
            "items": "minecraft:potion",
            "predicates": {"minecraft:potion_contents": {"effects": {"contains": [{
                "minecraft:speed": {},
                "minecraft:strength": {}
            }]}}}
        }))
        .ok_or("missing potion component predicate")?;
        let counted = StackPredicate::compile(&json!({
            "items": "minecraft:potion",
            "predicates": {"minecraft:potion_contents": {"effects": {"count": [{
                "test": {"minecraft:speed": {}, "minecraft:strength": {}},
                "count": 2
            }]}}}
        }))
        .ok_or("missing potion count predicate")?;
        let mut stack = ItemStack::new(1, &Item::POTION);
        let effect = |effect_id| StatusEffectInstance {
            effect_id,
            amplifier: 0,
            duration: 100,
            ambient: false,
            show_particles: true,
            show_icon: true,
        };
        stack.set_data_component(PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: vec![effect("minecraft:speed".into())],
            custom_name: None,
        });
        assert!(contains.matches(&stack));
        assert!(!counted.matches(&stack));
        stack.set_data_component(PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: vec![
                effect("minecraft:speed".into()),
                effect("minecraft:strength".into()),
            ],
            custom_name: None,
        });
        assert!(contains.matches(&stack));
        assert!(counted.matches(&stack));
        Ok(())
    }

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

#[cfg(test)]
mod shared_condition_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn invalid_player_and_condition_constraints_do_not_compile() {
        for player in [
            json!({"level":{"min":5,"max":2}}),
            json!({"gamemode":"survival"}),
            json!({"stats":[{"type":"minecraft:custom","stat":"minecraft:missing"}]}),
            json!({"input":{"jump":1}}),
            json!({"food":{"saturation":{"unexpected":1}}}),
        ] {
            assert!(ContextPlayer::compile(&player).is_none(), "{player}");
        }
        for condition in [
            json!({"type":"inverted","term":{"type":"match_tool","predicate":{"unknown":true}}}),
            json!({"type":"value_check","value":1,"range":{"bogus":1}}),
            json!({"type":"table_bonus","enchantment":"minecraft:looting","chances":[0,"bad"]}),
            json!({"type":"time_check","period":0,"value":1}),
        ] {
            assert!(
                ContextPredicate::compile(&condition).is_none(),
                "{condition}"
            );
        }
    }

    #[test]
    fn entity_predicates_reject_unknown_and_malformed_fields() {
        for entity in [
            json!({"minecraft:type_specific/lightning": {"unexpected": true}}),
            json!({"minecraft:type_specific/lightning": {"blocks_set_on_fire": {"min": 1, "bogus": 2}}}),
            json!({"minecraft:type_specific/cube_mob": {"size": {"min": 2, "max": 1}}}),
            json!({"minecraft:type_specific/sheep": {"sheared": 1}}),
            json!({"minecraft:type_specific/raider": {"has_raid": true, "unknown": false}}),
            json!({"minecraft:components": {"minecraft:unknown/variant": "minecraft:test"}}),
            json!({"minecraft:vehicle": {"minecraft:unknown": {}}}),
            json!({"minecraft:periodic_tick": 0}),
            json!({"minecraft:periodic_tick": 1.5}),
            json!({"minecraft:movement": {"speed": {"min": 2, "max": 1}}}),
            json!({"minecraft:movement": {"bogus": 1}}),
            json!({"minecraft:team": 5}),
            json!({"minecraft:effects": {"minecraft:missing": {}}}),
            json!({"minecraft:effects": {"minecraft:speed": {"bogus": true}}}),
            json!({"minecraft:entity_tags": {"all_of": [1]}}),
            json!({"minecraft:movement_affected_by": {"fluid": "minecraft:water"}}),
            json!({"minecraft:type_specific/fishing_hook": {"in_open_water": true}}),
        ] {
            assert!(ContextEntity::compile(&entity).is_none(), "{entity}");
        }
    }

    #[test]
    fn entity_predicates_compile_supported_vanilla_subtypes() {
        for entity in [
            json!({"minecraft:components": {"minecraft:sheep/color": "minecraft:red"}}),
            json!({"minecraft:components": {"minecraft:chicken/variant": "minecraft:warm"}}),
            json!({"minecraft:components": {"minecraft:mooshroom/variant": "minecraft:brown"}}),
            json!({"minecraft:type_specific/cube_mob": {"size": {"min": 2}}}),
            json!({"minecraft:type_specific/sheep": {"sheared": false}}),
            json!({"minecraft:type_specific/raider": {"has_raid": true, "is_captain": false}}),
            json!({"minecraft:type_specific/lightning": {
                "blocks_set_on_fire": {"min": 0},
                "entity_struck": {"minecraft:entity_type": "minecraft:pig"}
            }}),
            json!({"minecraft:periodic_tick": 5}),
            json!({"minecraft:movement": {
                "x": {"min": -2, "max": 2},
                "speed": {"max": 3},
                "fall_distance": {"min": 1}
            }}),
            json!({"minecraft:movement_affected_by": {"block": {"blocks": "minecraft:ice"}}}),
            json!({"minecraft:targeted_entity": {"minecraft:entity_type": "minecraft:player"}}),
            json!({"minecraft:team": "red"}),
            json!({"minecraft:effects": {"minecraft:speed": {
                "amplifier": {"min": 1},
                "duration": {"min": 20},
                "ambient": false,
                "visible": true
            }}}),
            json!({"minecraft:entity_tags": {
                "any_of": ["a", "b"],
                "all_of": ["a"],
                "none_of": ["c"]
            }}),
            json!({"minecraft:type_specific/fishing_hook": {}}),
        ] {
            assert!(ContextEntity::compile(&entity).is_some(), "{entity}");
        }
    }

    #[test]
    fn object_reference_conditions_compile() {
        let predicate = ContextPredicate::compile(&json!({
            "type": "minecraft:reference",
            "name": "example:referenced"
        }))
        .expect("reference should compile");
        assert!(matches!(predicate, ContextPredicate::Reference(_)));
        assert!(
            ContextPredicate::compile(&json!({
                "type": "minecraft:reference",
                "name": "example:referenced",
                "unexpected": true
            }))
            .is_none()
        );
    }
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    #[test]
    fn shared_predicate_graph_is_validated_once_and_cycles_fail()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut graph = std::collections::BTreeMap::new();
        for index in 0..10 {
            let id = Identifier::parse(&format!("test:p{index}"))?;
            let predicate = if index == 9 {
                ContextPredicate::Constant(true)
            } else {
                let next = ContextPredicate::Reference(Identifier::parse(&format!(
                    "test:p{}",
                    index + 1
                ))?);
                ContextPredicate::AllOf(vec![next.clone(), next])
            };
            graph.insert(id, predicate);
        }
        let root = ContextPredicate::Reference(Identifier::parse("test:p0")?);
        let reads = std::cell::Cell::new(0);
        assert!(root.validate_references(&|id| {
            reads.set(reads.get() + 1);
            graph.get(id).map(std::borrow::Cow::Borrowed)
        }));
        assert_eq!(reads.get(), 10);
        graph.insert(Identifier::parse("test:p9")?, root.clone());
        assert!(!root.validate_references(&|id| graph.get(id).map(std::borrow::Cow::Borrowed)));
        Ok(())
    }

    #[test]
    fn exponentially_expanded_predicates_are_rejected() -> Result<(), Box<dyn std::error::Error>> {
        let mut graph = std::collections::BTreeMap::new();
        for index in (0..20).rev() {
            let next =
                ContextPredicate::Reference(Identifier::parse(&format!("test:p{}", index + 1))?);
            graph.insert(
                Identifier::parse(&format!("test:p{index}"))?,
                ContextPredicate::AllOf(vec![next.clone(), next]),
            );
        }
        graph.insert(
            Identifier::parse("test:p20")?,
            ContextPredicate::Constant(true),
        );
        let root = ContextPredicate::Reference(Identifier::parse("test:p0")?);
        assert!(!root.validate_references(&|id| graph.get(id).map(std::borrow::Cow::Borrowed)));
        Ok(())
    }

    #[test]
    fn exact_constant_provider_is_a_range() {
        let value = serde_json::json!({"type":"minecraft:int_value_check", "value":1, "test":{"type":"minecraft:constant", "value":1}});
        assert_eq!(
            ContextPredicate::compile(&value),
            Some(ContextPredicate::Constant(true))
        );
    }
}
