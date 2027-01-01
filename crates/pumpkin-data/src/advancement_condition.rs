mod compile;
mod context;
mod damage_context;
pub use context::{
    ContextBlock, ContextEntity, ContextLocation, ContextPlayer, ContextPredicate, EntityFlag,
    EntityPart, EquipmentRequirement, PlayerAdvancementPredicate, StackPredicate,
};
pub use damage_context::{DamageContextPredicate, DamageSourceContextPredicate};

use crate::{
    damage::DamageType,
    tag::{RegistryKey, Taggable, get_tag_values},
};
use serde_json::Value;

pub type ItemEnchantment<'a> = (&'a str, u32);
pub type InventoryItemSnapshot<'a> = (&'a str, u32, &'a [ItemEnchantment<'a>]);

/// Checks if an expected identifier equals the actual identifier, ignoring "minecraft:" prefix.
#[must_use]
pub fn matches_id(expected: &str, actual: &str) -> bool {
    let exp_clean = expected.strip_prefix("minecraft:").unwrap_or(expected);
    let act_clean = actual.strip_prefix("minecraft:").unwrap_or(actual);
    exp_clean == act_clean
}

/// Matches an identifier or tag against a registry tag collection.
#[must_use]
pub fn matches_tag_or_id(registry_key: RegistryKey, expected: &str, actual: &str) -> bool {
    if let Some(tag_name) = expected.strip_prefix('#') {
        if let Some(values) = get_tag_values(registry_key, tag_name) {
            let act_clean = actual.strip_prefix("minecraft:").unwrap_or(actual);
            return values.iter().any(|v| {
                let v_clean = v.strip_prefix("minecraft:").unwrap_or(v);
                v_clean == act_clean
            });
        }
        if !tag_name.contains(':') {
            let full_tag = format!("minecraft:{tag_name}");
            if let Some(values) = get_tag_values(registry_key, &full_tag) {
                let act_clean = actual.strip_prefix("minecraft:").unwrap_or(actual);
                return values.iter().any(|v| {
                    let v_clean = v.strip_prefix("minecraft:").unwrap_or(v);
                    v_clean == act_clean
                });
            }
        }
        false
    } else {
        matches_id(expected, actual)
    }
}

/// Matches against a string, tag, or array of strings/tags in JSON.
#[must_use]
pub fn matches_any_tag_or_id(registry_key: RegistryKey, expected: &Value, actual: &str) -> bool {
    match expected {
        Value::String(s) => matches_tag_or_id(registry_key, s, actual),
        Value::Array(arr) => arr.iter().any(|item| {
            item.as_str()
                .is_some_and(|s| matches_tag_or_id(registry_key, s, actual))
        }),
        _ => false,
    }
}

/// Checks if integer value is within the specified bounds (single number or `{"min": ..., "max": ...}`).
#[must_use]
pub fn matches_int_bounds(bounds: &Value, val: i64) -> bool {
    IntBounds::from_value(bounds).is_none_or(|b| b.matches(val))
}

/// Checks if float value is within the specified bounds (single number or `{"min": ..., "max": ...}`).
#[must_use]
pub fn matches_float_bounds(bounds: &Value, val: f64) -> bool {
    FloatBounds::from_value(bounds).is_none_or(|b| b.matches(val))
}

/// Strongly-typed bounds for integer numbers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntBounds {
    pub min: Option<i64>,
    pub max: Option<i64>,
}

impl IntBounds {
    #[must_use]
    pub fn matches(&self, val: i64) -> bool {
        self.min.is_none_or(|min| val >= min) && self.max.is_none_or(|max| val <= max)
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Option<Self> {
        match val {
            Value::Number(n) => n.as_i64().map(|v| Self {
                min: Some(v),
                max: Some(v),
            }),
            Value::Object(map) => {
                let min = map.get("min").and_then(Value::as_i64);
                let max = map.get("max").and_then(Value::as_i64);
                Some(Self { min, max })
            }
            _ => None,
        }
    }
}

/// Strongly-typed bounds for floating point numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct FloatBounds {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl FloatBounds {
    #[must_use]
    pub fn matches(&self, val: f64) -> bool {
        !self.min.is_some_and(|min| min > val) && !self.max.is_some_and(|max| max < val)
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Option<Self> {
        match val {
            Value::Number(n) => n.as_f64().map(|v| Self {
                min: Some(v),
                max: Some(v),
            }),
            Value::Object(map) => {
                let min = map.get("min").and_then(Value::as_f64);
                let max = map.get("max").and_then(Value::as_f64);
                Some(Self { min, max })
            }
            _ => None,
        }
    }
}

/// Matches against one or more item/block/entity tags or IDs.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct TagOrIdMatcher {
    pub patterns: Vec<String>,
    pub match_none: bool,
}

impl TagOrIdMatcher {
    #[must_use]
    pub fn matches_identifier(&self, actual: &str) -> bool {
        if self.patterns.is_empty() {
            return !self.match_none;
        }
        self.patterns
            .iter()
            .any(|expected| matches_id(expected, actual))
    }

    #[must_use]
    pub fn matches(&self, registry_key: RegistryKey, actual: &str) -> bool {
        if self.patterns.is_empty() {
            return !self.match_none;
        }
        self.patterns
            .iter()
            .any(|pattern| matches_tag_or_id(registry_key, pattern, actual))
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Option<Self> {
        match val {
            Value::String(s) => Some(Self {
                patterns: vec![s.clone()],
                match_none: false,
            }),
            Value::Array(arr) => {
                let patterns = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(ToString::to_string))
                    .collect::<Vec<_>>();
                Some(Self {
                    match_none: patterns.is_empty(),
                    patterns,
                })
            }
            _ => None,
        }
    }
}

/// Enchantment requirement for an item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnchantmentPredicate {
    pub enchantments: Option<TagOrIdMatcher>,
    pub levels: Option<IntBounds>,
}

/// Strongly-typed condition for item matching.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ItemPredicate {
    pub items: Option<TagOrIdMatcher>,
    pub count: Option<IntBounds>,
    pub durability: Option<IntBounds>,
    pub enchantments: Vec<EnchantmentPredicate>,
}

impl ItemPredicate {
    #[must_use]
    pub fn matches(&self, item_key: &str, count: u32, enchantments: &[(&str, u32)]) -> bool {
        if let Some(items) = &self.items
            && !items.matches(RegistryKey::Item, item_key)
        {
            return false;
        }
        if let Some(count_bounds) = &self.count
            && !count_bounds.matches(i64::from(count))
        {
            return false;
        }
        for target_ench in &self.enchantments {
            let matched = enchantments.iter().any(|(name, level)| {
                target_ench.enchantments.as_ref().is_none_or(|selector| {
                    !selector.patterns.is_empty()
                        && selector.matches(RegistryKey::Enchantment, name)
                }) && target_ench
                    .levels
                    .as_ref()
                    .is_none_or(|bounds| bounds.matches(i64::from(*level)))
            });
            if !matched {
                return false;
            }
        }
        true
    }

    #[must_use]
    pub fn from_value(pred_val: &Value) -> Self {
        let Value::Object(pred_map) = pred_val else {
            return TagOrIdMatcher::from_value(pred_val).map_or_else(Self::default, |matcher| {
                Self {
                    items: Some(matcher),
                    count: None,
                    durability: None,
                    enchantments: Vec::new(),
                }
            });
        };

        let items = pred_map.get("items").and_then(TagOrIdMatcher::from_value);
        let count = pred_map.get("count").and_then(IntBounds::from_value);
        let durability = pred_map.get("durability").and_then(IntBounds::from_value);

        let mut enchantments = Vec::new();
        if let Some(predicates) = pred_map.get("predicates").and_then(Value::as_object)
            && let Some(enchants) = predicates
                .get("minecraft:enchantments")
                .and_then(Value::as_array)
        {
            for ench_cond in enchants {
                enchantments.push(EnchantmentPredicate {
                    enchantments: ench_cond
                        .get("enchantments")
                        .and_then(TagOrIdMatcher::from_value),
                    levels: ench_cond.get("levels").and_then(IntBounds::from_value),
                });
            }
        }

        Self {
            items,
            count,
            durability,
            enchantments,
        }
    }
}

/// Slot condition for `minecraft:inventory_changed`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InventorySlotsPredicate {
    pub empty: Option<IntBounds>,
    pub full: Option<IntBounds>,
    pub occupied: Option<IntBounds>,
}

/// Strongly-typed condition for `minecraft:inventory_changed`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InventoryChangedPredicate {
    pub items: Vec<ItemPredicate>,
    pub slots: Option<InventorySlotsPredicate>,
}

impl InventoryChangedPredicate {
    #[must_use]
    pub fn matches(
        &self,
        inventory: &[InventoryItemSnapshot<'_>],
        slots_full: usize,
        slots_empty: usize,
        slots_occupied: usize,
    ) -> bool {
        if let Some(slots) = &self.slots {
            if let Some(empty) = &slots.empty
                && !empty.matches(slots_empty as i64)
            {
                return false;
            }
            if let Some(full) = &slots.full
                && !full.matches(slots_full as i64)
            {
                return false;
            }
            if let Some(occupied) = &slots.occupied
                && !occupied.matches(slots_occupied as i64)
            {
                return false;
            }
        }

        if self.items.len() <= 1 {
            return self.items.iter().all(|item_pred| {
                inventory
                    .iter()
                    .any(|(key, count, enchants)| item_pred.matches(key, *count, enchants))
            });
        }
        let mut remaining = self.items.clone();
        for (key, count, enchants) in inventory {
            if *count != 0 {
                remaining.retain(|item_pred| !item_pred.matches(key, *count, enchants));
                if remaining.is_empty() {
                    break;
                }
            }
        }
        remaining.is_empty()
    }

    #[must_use]
    pub fn matches_changed(
        &self,
        inventory: &[InventoryItemSnapshot<'_>],
        changed: Option<InventoryItemSnapshot<'_>>,
        slots_full: usize,
        slots_empty: usize,
        slots_occupied: usize,
    ) -> bool {
        if self.items.len() == 1 {
            let slot_only = Self {
                items: Vec::new(),
                slots: self.slots.clone(),
            };
            return slot_only.matches(inventory, slots_full, slots_empty, slots_occupied)
                && changed.is_some_and(|(key, count, enchantments)| {
                    count != 0 && self.items[0].matches(key, count, enchantments)
                });
        }
        self.matches(inventory, slots_full, slots_empty, slots_occupied)
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };

        let slots = map
            .get("slots")
            .and_then(Value::as_object)
            .map(|slots_map| InventorySlotsPredicate {
                empty: slots_map.get("empty").and_then(IntBounds::from_value),
                full: slots_map.get("full").and_then(IntBounds::from_value),
                occupied: slots_map.get("occupied").and_then(IntBounds::from_value),
            });

        let mut items = Vec::new();
        if let Some(items_val) = map.get("items").and_then(Value::as_array) {
            for item_val in items_val {
                items.push(ItemPredicate::from_value(item_val));
            }
        }

        Self { items, slots }
    }
}

/// Strongly-typed location condition.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct LocationPredicate {
    pub x: Option<FloatBounds>,
    pub y: Option<FloatBounds>,
    pub z: Option<FloatBounds>,
    pub biome: Option<TagOrIdMatcher>,
    pub dimension: Option<String>,
    pub block: Option<TagOrIdMatcher>,
    pub can_see_sky: Option<bool>,
    pub smokey: Option<bool>,
    pub structure: Option<TagOrIdMatcher>,
    pub stepping_on: Option<TagOrIdMatcher>,
    pub feet_item: Option<TagOrIdMatcher>,
}

impl LocationPredicate {
    #[must_use]
    #[expect(clippy::too_many_arguments)]
    pub fn matches(
        &self,
        pos: (f64, f64, f64),
        biome: Option<&str>,
        dimension: Option<&str>,
        step_block: Option<&str>,
        can_see_sky: Option<bool>,
        smokey: Option<bool>,
        stepping_block: Option<&str>,
        feet_item: Option<&str>,
    ) -> bool {
        self.matches_with_structure(
            pos,
            biome,
            dimension,
            step_block,
            can_see_sky,
            smokey,
            stepping_block,
            feet_item,
            |_| false,
        )
    }

    #[must_use]
    #[expect(clippy::too_many_arguments)]
    pub fn matches_with_structure(
        &self,
        pos: (f64, f64, f64),
        biome: Option<&str>,
        dimension: Option<&str>,
        step_block: Option<&str>,
        can_see_sky: Option<bool>,
        smokey: Option<bool>,
        stepping_block: Option<&str>,
        feet_item: Option<&str>,
        structure_matches: impl FnOnce(&TagOrIdMatcher) -> bool,
    ) -> bool {
        if let Some(x) = &self.x
            && !x.matches(pos.0)
        {
            return false;
        }
        if let Some(y) = &self.y
            && !y.matches(pos.1)
        {
            return false;
        }
        if let Some(z) = &self.z
            && !z.matches(pos.2)
        {
            return false;
        }
        if let Some(expected_dim) = &self.dimension {
            let Some(dim) = dimension else {
                return false;
            };
            if !matches_id(expected_dim, dim) {
                return false;
            }
        }
        if let Some(biome_matcher) = &self.biome {
            let Some(b) = biome else {
                return false;
            };
            if !biome_matcher.matches(RegistryKey::WorldgenBiome, b) {
                return false;
            }
        }
        if let Some(block_matcher) = &self.block {
            let Some(blk) = step_block else {
                return false;
            };
            if !block_matcher.matches(RegistryKey::Block, blk) {
                return false;
            }
        }
        if let Some(stepping_matcher) = &self.stepping_on {
            let Some(blk) = stepping_block else {
                return false;
            };
            if !stepping_matcher.matches(RegistryKey::Block, blk) {
                return false;
            }
        }
        if let Some(feet_matcher) = &self.feet_item {
            let Some(f) = feet_item else {
                return false;
            };
            if !feet_matcher.matches(RegistryKey::Item, f) {
                return false;
            }
        }
        if let Some(expected_sky) = self.can_see_sky
            && can_see_sky != Some(expected_sky)
        {
            return false;
        }
        if let Some(expected_smokey) = self.smokey
            && smokey != Some(expected_smokey)
        {
            return false;
        }
        self.structure.as_ref().is_none_or(structure_matches)
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };

        let loc_val = map
            .get("player")
            .and_then(|p| p.get("predicate"))
            .and_then(|pred| {
                pred.get("minecraft:location")
                    .or_else(|| pred.get("location"))
            })
            .or_else(|| map.get("location"))
            .unwrap_or(val);
        let loc_map = loc_val.as_object().unwrap_or(map);

        let (x, y, z) = loc_map
            .get("position")
            .map_or((None, None, None), |pos_val| {
                (
                    pos_val.get("x").and_then(FloatBounds::from_value),
                    pos_val.get("y").and_then(FloatBounds::from_value),
                    pos_val.get("z").and_then(FloatBounds::from_value),
                )
            });

        let biome = loc_map
            .get("biomes")
            .or_else(|| loc_map.get("biome"))
            .and_then(TagOrIdMatcher::from_value);

        let dimension = loc_map
            .get("dimension")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let block = loc_map
            .get("block")
            .or_else(|| loc_map.get("blocks"))
            .and_then(|b_val| {
                let pred = b_val.get("blocks").unwrap_or(b_val);
                TagOrIdMatcher::from_value(pred)
            });

        let can_see_sky = loc_map.get("can_see_sky").and_then(Value::as_bool);
        let smokey = loc_map.get("smokey").and_then(Value::as_bool);
        let structure = loc_map
            .get("structures")
            .or_else(|| loc_map.get("structure"))
            .and_then(TagOrIdMatcher::from_value);

        let player_pred = map.get("player").and_then(|p| p.get("predicate"));
        let stepping_on = player_pred
            .and_then(|p| {
                p.get("minecraft:stepping_on")
                    .or_else(|| p.get("stepping_on"))
            })
            .and_then(|s| s.get("block").or_else(|| s.get("blocks")))
            .and_then(|b| b.get("blocks").or(Some(b)))
            .and_then(TagOrIdMatcher::from_value);
        let feet_item = player_pred
            .and_then(|p| p.get("minecraft:equipment").or_else(|| p.get("equipment")))
            .and_then(|eq| eq.get("feet"))
            .and_then(|f| f.get("items"))
            .and_then(TagOrIdMatcher::from_value);

        Self {
            x,
            y,
            z,
            biome,
            dimension,
            block,
            can_see_sky,
            smokey,
            structure,
            stepping_on,
            feet_item,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ItemUsedOnBlockPredicate {
    pub blocks: Option<TagOrIdMatcher>,
    pub items: Option<TagOrIdMatcher>,
    pub state_key: Option<String>,
    pub state_value: Option<String>,
    pub smokey: Option<bool>,
    pub biome: Option<String>,
}

impl ItemUsedOnBlockPredicate {
    #[must_use]
    pub fn matches(
        &self,
        block_id: &str,
        item_id: &str,
        block_state: Option<(&str, &str)>,
        smokey: Option<bool>,
        biome: Option<&str>,
    ) -> bool {
        if let Some(block_matcher) = &self.blocks
            && !block_matcher.matches(RegistryKey::Block, block_id)
        {
            return false;
        }
        if let Some(item_matcher) = &self.items
            && !item_matcher.matches(RegistryKey::Item, item_id)
        {
            return false;
        }
        if let Some(expected_key) = &self.state_key {
            let Some((k, v)) = block_state else {
                return false;
            };
            if expected_key != k {
                return false;
            }
            if let Some(expected_val) = &self.state_value
                && expected_val != v
            {
                return false;
            }
        }
        if let Some(expected_smokey) = self.smokey
            && smokey != Some(expected_smokey)
        {
            return false;
        }
        if let Some(expected_biome) = &self.biome {
            let Some(b) = biome else {
                return false;
            };
            if !matches_id(expected_biome, b) {
                return false;
            }
        }
        true
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let loc = val.get("location").unwrap_or(val);
        let mut block_patterns = Vec::new();
        let mut item_patterns = Vec::new();
        let mut state_key = None;
        let mut state_value = None;
        let mut smokey = None;
        let mut biome = None;

        let mut terms = Vec::new();
        if let Some(arr) = loc.get("terms").and_then(Value::as_array) {
            terms.extend(arr.iter());
        } else {
            terms.push(loc);
        }

        for term in terms {
            let pred = term.get("predicate").unwrap_or(term);
            let blk = pred.get("block").unwrap_or(pred);
            if let Some(b_val) = blk.get("blocks").or_else(|| blk.get("block")) {
                if let Some(s) = b_val.as_str() {
                    block_patterns.push(s.to_string());
                } else if let Some(arr) = b_val.as_array() {
                    for b in arr {
                        if let Some(s) = b.as_str() {
                            block_patterns.push(s.to_string());
                        }
                    }
                }
            }
            if let Some(st) = blk.get("state").and_then(Value::as_object) {
                for (k, v) in st {
                    state_key = Some(k.clone());
                    state_value = v.as_str().map(ToString::to_string);
                }
            }
            if let Some(sm) = pred.get("smokey").and_then(Value::as_bool) {
                smokey = Some(sm);
            }
            if let Some(b) = pred
                .get("biomes")
                .or_else(|| pred.get("biome"))
                .and_then(Value::as_str)
            {
                biome = Some(b.to_string());
            }
            if let Some(i_val) = pred.get("items").or_else(|| pred.get("item")) {
                if let Some(s) = i_val.as_str() {
                    item_patterns.push(s.to_string());
                } else if let Some(arr) = i_val.as_array() {
                    for i in arr {
                        if let Some(s) = i.as_str() {
                            item_patterns.push(s.to_string());
                        }
                    }
                }
            }
        }

        Self {
            blocks: (!block_patterns.is_empty()).then_some(TagOrIdMatcher {
                match_none: false,
                patterns: block_patterns,
            }),
            items: (!item_patterns.is_empty()).then_some(TagOrIdMatcher {
                match_none: false,
                patterns: item_patterns,
            }),
            state_key,
            state_value,
            smokey,
            biome,
        }
    }
}

/// Strongly-typed entity condition.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct EntityPredicate {
    pub entity_type: Option<TagOrIdMatcher>,
    pub distance_horizontal: Option<FloatBounds>,
    pub distance_absolute: Option<FloatBounds>,
    pub is_baby: Option<bool>,
    pub vehicle_type: Option<TagOrIdMatcher>,
    pub passenger_type: Option<TagOrIdMatcher>,
    pub stepping_on: Option<String>,
    pub looking_at: Option<TagOrIdMatcher>,
    pub feet_item: Option<TagOrIdMatcher>,
    pub safe_armor_disallowed: Option<bool>,
    /// The terms of a condition list, all of which must match as well.
    pub all_of: Vec<Self>,
    /// The terms of an `any_of` condition, at least one of which must match as well.
    pub any_of: Option<Vec<Self>>,
}

impl EntityPredicate {
    #[must_use]
    pub fn matches(&self, entity_type: &str, distance: Option<f64>, is_baby: Option<bool>) -> bool {
        self.matches_with_distances(entity_type, distance, distance, is_baby)
    }

    fn matches_with_distances(
        &self,
        entity_type: &str,
        horizontal: Option<f64>,
        absolute: Option<f64>,
        is_baby: Option<bool>,
    ) -> bool {
        if !self
            .all_of
            .iter()
            .all(|term| term.matches_with_distances(entity_type, horizontal, absolute, is_baby))
            || self.any_of.as_ref().is_some_and(|terms| {
                !terms.iter().any(|term| {
                    term.matches_with_distances(entity_type, horizontal, absolute, is_baby)
                })
            })
        {
            return false;
        }
        if let Some(types) = &self.entity_type
            && !types.matches(RegistryKey::EntityType, entity_type)
        {
            return false;
        }
        if let Some(dist_bounds) = &self.distance_horizontal {
            let Some(d) = horizontal else {
                return false;
            };
            if !dist_bounds.matches(d) {
                return false;
            }
        }
        if let Some(dist_bounds) = &self.distance_absolute {
            let Some(d) = absolute else {
                return false;
            };
            if !dist_bounds.matches(d) {
                return false;
            }
        }
        if let Some(expected_baby) = self.is_baby
            && is_baby != Some(expected_baby)
        {
            return false;
        }
        true
    }

    /// Whether this predicate, or any term it must also match, rejects piglin-safe armor.
    #[must_use]
    pub fn disallows_safe_armor(&self) -> bool {
        self.safe_armor_disallowed == Some(true)
            || self.all_of.iter().any(Self::disallows_safe_armor)
    }

    /// The vehicle and passenger conditions of `started_riding`, including every term in `all_of`.
    #[must_use]
    pub fn matches_riding(&self, vehicle_type: Option<&str>, passenger_type: Option<&str>) -> bool {
        let matches = |types: Option<&TagOrIdMatcher>, actual: Option<&str>| {
            types.is_none_or(|types| {
                actual.is_some_and(|actual| types.matches(RegistryKey::EntityType, actual))
            })
        };
        matches(self.vehicle_type.as_ref(), vehicle_type)
            && matches(self.passenger_type.as_ref(), passenger_type)
            && self
                .all_of
                .iter()
                .all(|term| term.matches_riding(vehicle_type, passenger_type))
            && self.any_of.as_ref().is_none_or(|terms| {
                terms
                    .iter()
                    .any(|term| term.matches_riding(vehicle_type, passenger_type))
            })
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let pred_val = val.get("predicate").unwrap_or(val);
        let Value::Object(map) = pred_val else {
            return Self::default();
        };

        let entity_type = map
            .get("minecraft:entity_type")
            .or_else(|| {
                map.get("type").filter(|t| {
                    t.as_str().is_none_or(|s| {
                        !matches!(
                            s,
                            "minecraft:all_of"
                                | "minecraft:any_of"
                                | "minecraft:entity_properties"
                                | "minecraft:inverted"
                                | "minecraft:location_check"
                                | "minecraft:match_block"
                                | "minecraft:match_tool"
                        )
                    })
                })
            })
            .and_then(TagOrIdMatcher::from_value);

        let (distance_horizontal, distance_absolute) = map
            .get("minecraft:distance")
            .or_else(|| map.get("distance"))
            .map_or((None, None), |dist_val| {
                (
                    dist_val.get("horizontal").and_then(FloatBounds::from_value),
                    dist_val.get("absolute").and_then(FloatBounds::from_value),
                )
            });

        let is_baby = map
            .get("minecraft:flags")
            .or_else(|| map.get("flags"))
            .and_then(|f| f.get("is_baby"))
            .and_then(Value::as_bool);

        let (vehicle_type, passenger_type) = map
            .get("minecraft:vehicle")
            .or_else(|| map.get("vehicle"))
            .map_or((None, None), |v| {
                let vt = v
                    .get("minecraft:entity_type")
                    .or_else(|| v.get("type"))
                    .and_then(TagOrIdMatcher::from_value);
                let pt = v
                    .get("minecraft:passenger")
                    .or_else(|| v.get("passenger"))
                    .and_then(|p| p.get("minecraft:entity_type").or_else(|| p.get("type")))
                    .and_then(TagOrIdMatcher::from_value);
                (vt, pt)
            });

        let stepping_on = map
            .get("minecraft:stepping_on")
            .or_else(|| map.get("stepping_on"))
            .and_then(|s| s.get("block").or_else(|| s.get("blocks")))
            .and_then(|b| b.get("blocks").or(Some(b)))
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let looking_at = map
            .get("minecraft:type_specific/player")
            .and_then(|p| p.get("looking_at"))
            .and_then(|l| l.get("minecraft:entity_type").or_else(|| l.get("type")))
            .and_then(TagOrIdMatcher::from_value);

        let feet_item = map
            .get("minecraft:equipment")
            .or_else(|| map.get("equipment"))
            .and_then(|eq| eq.get("feet"))
            .and_then(|f| f.get("items"))
            .and_then(TagOrIdMatcher::from_value);

        let val_str = val.to_string();
        let safe_armor_disallowed = (val_str.contains("piglin_safe_armor")
            && (val_str.contains("inverted") || val_str.contains("minecraft:inverted")))
        .then_some(true);

        Self {
            entity_type,
            distance_horizontal,
            distance_absolute,
            is_baby,
            vehicle_type,
            passenger_type,
            stepping_on,
            looking_at,
            feet_item,
            safe_armor_disallowed,
            all_of: Vec::new(),
            any_of: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KilledEntityPredicate {
    entity: Option<ContextEntity>,
    direct_entity: Option<TagOrIdMatcher>,
    damage_tags: Vec<(TagOrIdMatcher, bool)>,
}

impl KilledEntityPredicate {
    #[must_use]
    pub fn matches(
        &self,
        entity_type: &str,
        horizontal_distance: f64,
        absolute_distance: f64,
        damage_type: DamageType,
        direct_entity_type: Option<&str>,
    ) -> bool {
        self.entity.as_ref().is_none_or(|entity| {
            entity.0.iter().all(|part| match part {
                EntityPart::Types(types) => types.matches(RegistryKey::EntityType, entity_type),
                EntityPart::Distance(bounds) => {
                    let horizontal = Some(horizontal_distance);
                    let absolute = Some(absolute_distance);
                    bounds[3]
                        .as_ref()
                        .is_none_or(|bounds| horizontal.is_some_and(|value| bounds.matches(value)))
                        && bounds[4].as_ref().is_none_or(|bounds| {
                            absolute.is_some_and(|value| bounds.matches(value))
                        })
                }
                _ => false,
            })
        }) && self.matches_damage(damage_type, direct_entity_type)
    }

    #[must_use]
    pub fn matches_damage(
        &self,
        damage_type: DamageType,
        direct_entity_type: Option<&str>,
    ) -> bool {
        self.direct_entity.as_ref().is_none_or(|expected| {
            direct_entity_type
                .is_some_and(|actual| expected.matches(RegistryKey::EntityType, actual))
        }) && self.damage_tags.iter().all(|(types, expected)| {
            types.patterns.iter().any(|name| {
                name.strip_prefix('#').map_or_else(
                    || {
                        DamageType::from_name(name.trim_start_matches("minecraft:"))
                            .is_some_and(|kind| kind.id == damage_type.id)
                    },
                    |tag| damage_type.is_tagged_with(tag).unwrap_or(false),
                )
            }) == *expected
        })
    }

    #[must_use]
    pub fn entity(&self) -> Option<&ContextEntity> {
        self.entity.as_ref()
    }

    fn from_value(val: &Value) -> Self {
        let killing_blow = val.get("killing_blow");
        let direct_entity = killing_blow
            .and_then(|blow| blow.get("direct_entity"))
            .filter(|entity| !entity.is_null())
            .map(|entity| {
                entity
                    .get("minecraft:entity_type")
                    .and_then(TagOrIdMatcher::from_value)
                    .unwrap_or_default()
            });
        let damage_tags = killing_blow
            .and_then(|blow| blow.get("tags"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|entry| {
                let tag = TagOrIdMatcher::from_value(entry.get("id")?)?;
                let expected = entry.get("expected")?.as_bool()?;
                Some((tag, expected))
            })
            .collect();
        Self {
            entity: val.get("entity").and_then(compile::entity_predicate),
            direct_entity,
            damage_tags,
        }
    }
}

/// Strongly-typed mob effect instance condition.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MobEffectPredicate {
    pub effect: String,
    pub amplifier: Option<IntBounds>,
    pub duration: Option<IntBounds>,
    pub ambient: Option<bool>,
    pub visible: Option<bool>,
}

impl MobEffectPredicate {
    #[must_use]
    pub fn matches(&self, effect: &crate::potion::Effect) -> bool {
        if !matches_id(&self.effect, effect.effect_type.minecraft_name) {
            return false;
        }
        if let Some(amplifier) = &self.amplifier
            && !amplifier.matches(i64::from(effect.amplifier))
        {
            return false;
        }
        if let Some(duration) = &self.duration
            && !duration.matches(i64::from(effect.duration))
        {
            return false;
        }
        if let Some(ambient) = self.ambient
            && ambient != effect.ambient
        {
            return false;
        }
        if let Some(visible) = self.visible
            && visible != effect.show_particles
        {
            return false;
        }
        true
    }
}

/// Strongly-typed condition for `minecraft:effects_changed`.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct MobEffectsPredicate {
    pub effects: Vec<MobEffectPredicate>,
}

impl MobEffectsPredicate {
    #[must_use]
    pub fn matches(&self, active_effects: &[crate::potion::Effect]) -> bool {
        self.effects
            .iter()
            .all(|expected| active_effects.iter().any(|actual| expected.matches(actual)))
    }

    /// Matches one collection element the way vanilla's `MobEffectsPredicate::test` does.
    #[must_use]
    pub fn matches_effect(&self, effect: &crate::potion::Effect) -> bool {
        self.effects
            .iter()
            .find(|expected| matches_id(&expected.effect, effect.effect_type.minecraft_name))
            .is_some_and(|expected| expected.matches(effect))
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Some(map) = val.as_object() else {
            return Self::default();
        };
        let effects = map
            .iter()
            .map(|(effect, predicate)| MobEffectPredicate {
                effect: effect.clone(),
                amplifier: predicate.get("amplifier").and_then(IntBounds::from_value),
                duration: predicate.get("duration").and_then(IntBounds::from_value),
                ambient: predicate.get("ambient").and_then(Value::as_bool),
                visible: predicate.get("visible").and_then(Value::as_bool),
            })
            .collect();
        Self { effects }
    }
}

/// Strongly-typed damage condition.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct DamagePredicate {
    pub blocked: Option<bool>,
    pub deflector: Option<bool>,
    pub is_mace_smash: Option<bool>,
    pub direct_entity: Option<String>,
    pub dealt: Option<FloatBounds>,
    pub taken: Option<FloatBounds>,
}

impl DamagePredicate {
    #[must_use]
    pub fn matches(&self, is_blocked: bool, is_deflector: bool, damage: Option<f64>) -> bool {
        self.matches_with_context(is_blocked, is_deflector, false, damage, None)
    }

    #[must_use]
    pub fn matches_with_context(
        &self,
        is_blocked: bool,
        is_deflector: bool,
        is_mace_smash: bool,
        damage: Option<f64>,
        direct_entity_type: Option<&str>,
    ) -> bool {
        self.matches_with_damage(
            is_blocked,
            is_deflector,
            is_mace_smash,
            damage,
            damage,
            direct_entity_type,
        )
    }

    #[must_use]
    pub fn matches_with_damage(
        &self,
        is_blocked: bool,
        is_deflector: bool,
        is_mace_smash: bool,
        dealt_damage: Option<f64>,
        taken_damage: Option<f64>,
        direct_entity_type: Option<&str>,
    ) -> bool {
        if let Some(blocked) = self.blocked
            && blocked != is_blocked
        {
            return false;
        }
        if let Some(deflector) = self.deflector
            && deflector != is_deflector
        {
            return false;
        }
        if let Some(expected_mace) = self.is_mace_smash
            && expected_mace != is_mace_smash
        {
            return false;
        }
        if let Some(expected_direct) = &self.direct_entity {
            let Some(actual_direct) = direct_entity_type else {
                return false;
            };
            if !matches_tag_or_id(RegistryKey::EntityType, expected_direct, actual_direct) {
                return false;
            }
        }
        if let Some(dealt) = &self.dealt {
            let Some(d) = dealt_damage else {
                return false;
            };
            if !dealt.matches(d) {
                return false;
            }
        }
        if let Some(taken) = &self.taken {
            let Some(d) = taken_damage else {
                return false;
            };
            if !taken.matches(d) {
                return false;
            }
        }
        true
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };

        let damage_obj = map.get("damage").unwrap_or(val);
        let blocked = damage_obj.get("blocked").and_then(Value::as_bool);
        let type_tags = damage_obj
            .get("type")
            .and_then(|t| t.get("tags"))
            .and_then(Value::as_array);
        let deflector = damage_obj
            .get("type")
            .and_then(|t| t.get("is_projectile"))
            .and_then(Value::as_bool)
            .or_else(|| {
                type_tags.and_then(|tags| {
                    tags.iter()
                        .find(|entry| {
                            entry
                                .get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|id| id.contains("projectile"))
                        })
                        .map(|entry| {
                            entry
                                .get("expected")
                                .and_then(Value::as_bool)
                                .unwrap_or(true)
                        })
                })
            });
        let is_mace_smash = type_tags.and_then(|tags| {
            tags.iter()
                .find(|entry| {
                    entry.get("id").and_then(Value::as_str) == Some("#minecraft:mace_smash")
                })
                .map(|entry| {
                    entry
                        .get("expected")
                        .and_then(Value::as_bool)
                        .unwrap_or(true)
                })
        });
        let direct_entity = damage_obj
            .get("type")
            .and_then(|t| t.get("direct_entity"))
            .and_then(|de| de.get("minecraft:entity_type"))
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let dealt = damage_obj.get("dealt").and_then(FloatBounds::from_value);
        let taken = damage_obj.get("taken").and_then(FloatBounds::from_value);

        Self {
            blocked,
            deflector,
            is_mace_smash,
            direct_entity,
            dealt,
            taken,
        }
    }
}

/// Strongly-typed dimension change condition.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DimensionPredicate {
    pub from: Option<String>,
    pub to: Option<String>,
}

impl DimensionPredicate {
    #[must_use]
    pub fn matches(&self, from: Option<&str>, to: &str) -> bool {
        if let Some(expected_from) = &self.from {
            let Some(f) = from else {
                return false;
            };
            if !matches_id(expected_from, f) {
                return false;
            }
        }
        if let Some(expected_to) = &self.to
            && !matches_id(expected_to, to)
        {
            return false;
        }
        true
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };
        let from = map
            .get("from")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let to = map
            .get("to")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        Self { from, to }
    }
}

/// Strongly-typed placed block condition.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct PlacedBlockPredicate {
    pub block: Option<TagOrIdMatcher>,
    pub item: Option<ItemPredicate>,
}

impl PlacedBlockPredicate {
    #[must_use]
    pub fn matches(&self, block_id: &str, item_id: Option<&str>) -> bool {
        if let Some(b) = &self.block
            && !b.matches(RegistryKey::Block, block_id)
        {
            return false;
        }
        if let Some(item_pred) = &self.item {
            let Some(actual_item) = item_id else {
                return false;
            };
            if !item_pred.matches(actual_item, 1, &[]) {
                return false;
            }
        }
        true
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };
        let block = map
            .get("block")
            .or_else(|| map.get("blocks"))
            .and_then(TagOrIdMatcher::from_value);
        let item = map.get("item").map(ItemPredicate::from_value);
        Self { block, item }
    }
}

/// Strongly-typed target hit condition.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct TargetHitPredicate {
    pub signal_strength: Option<IntBounds>,
    pub distance: Option<FloatBounds>,
}

impl TargetHitPredicate {
    #[must_use]
    pub fn matches(&self, signal: i32, distance: Option<f64>) -> bool {
        if let Some(sig) = &self.signal_strength
            && !sig.matches(i64::from(signal))
        {
            return false;
        }
        if let Some(dist) = &self.distance {
            let Some(d) = distance else {
                return false;
            };
            if !dist.matches(d) {
                return false;
            }
        }
        true
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };
        let signal_strength = map.get("signal_strength").and_then(IntBounds::from_value);
        let mut distance = None;
        if let Some(proj_val) = map.get("projectile") {
            let pred = proj_val.get("predicate").unwrap_or(proj_val);
            if let Some(dist_val) = pred
                .get("minecraft:distance")
                .or_else(|| pred.get("distance"))
            {
                distance = dist_val.get("horizontal").and_then(FloatBounds::from_value);
            }
        }
        Self {
            signal_strength,
            distance,
        }
    }
}

/// Strongly-typed beacon construction condition.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BeaconPredicate {
    pub level: Option<IntBounds>,
}

impl BeaconPredicate {
    #[must_use]
    pub fn matches(&self, level: i32) -> bool {
        self.level
            .as_ref()
            .is_none_or(|b| b.matches(i64::from(level)))
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };
        Self {
            level: map.get("level").and_then(IntBounds::from_value),
        }
    }
}

/// Strongly-typed animal breeding condition.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BredAnimalsPredicate {
    pub parent: Option<EntityPredicate>,
    pub partner: Option<EntityPredicate>,
    pub child: Option<EntityPredicate>,
}

impl BredAnimalsPredicate {
    #[must_use]
    pub fn matches(&self, entity_type: &str) -> bool {
        if let Some(p) = &self.parent
            && p.matches(entity_type, None, None)
        {
            return true;
        }
        if let Some(p) = &self.partner
            && p.matches(entity_type, None, None)
        {
            return true;
        }
        if let Some(c) = &self.child
            && c.matches(entity_type, None, None)
        {
            return true;
        }
        self.parent.is_none() && self.partner.is_none() && self.child.is_none()
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };
        let parent = map
            .get("parent")
            .map(|p| EntityPredicate::from_value(p.get("predicate").unwrap_or(p)));
        let partner = map
            .get("partner")
            .map(|p| EntityPredicate::from_value(p.get("predicate").unwrap_or(p)));
        let child = map
            .get("child")
            .map(|p| EntityPredicate::from_value(p.get("predicate").unwrap_or(p)));
        Self {
            parent,
            partner,
            child,
        }
    }
}

/// Strongly-typed recipe unlocked/crafted condition.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RecipePredicate {
    pub recipes: Vec<String>,
    pub match_none: bool,
}

impl RecipePredicate {
    #[must_use]
    pub fn matches(&self, recipe_id: &str) -> bool {
        if self.recipes.is_empty() {
            return !self.match_none;
        }
        self.recipes.iter().any(|r| matches_id(r, recipe_id))
    }

    #[must_use]
    pub fn from_value(val: &Value) -> Self {
        let Value::Object(map) = val else {
            return Self::default();
        };
        let mut recipes = Vec::new();
        if let Some(r_val) = map.get("recipes").or_else(|| map.get("recipe")) {
            match r_val {
                Value::String(s) => recipes.push(s.clone()),
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            recipes.push(s.to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        Self {
            match_none: recipes.is_empty()
                && (map.contains_key("recipes") || map.contains_key("recipe")),
            recipes,
        }
    }
}

/// Strongly-typed criterion conditions for all advancement trigger types.
#[derive(Clone, Debug, PartialEq)]
pub enum CriterionConditions {
    WithPlayer {
        predicate: ContextPredicate,
        conditions: Box<Self>,
    },
    InventoryChanged(InventoryChangedPredicate),
    Location(LocationPredicate),
    PlayerKilledEntity(KilledEntityPredicate),
    KilledByArrow,
    ArrowKills {
        victims: Vec<ContextPredicate>,
        unique_types: Option<IntBounds>,
        weapon: Option<Box<context::StackPredicate>>,
    },
    ChangedDimension(DimensionPredicate),
    SleptInBed,
    ConsumeItem(ItemPredicate),
    PlacedBlock(PlacedBlockPredicate),
    BlockLocation(ContextPredicate),
    BlockUse(Option<ContextPredicate>),
    BlockContact(ContextBlock),
    EnterBlock(TagOrIdMatcher),
    SlideDownBlock(TagOrIdMatcher),
    FishingRodHooked(ItemPredicate),
    FishingCatch {
        rod: Option<context::StackPredicate>,
        entity: Option<ContextPredicate>,
        item: Option<context::StackPredicate>,
    },
    FilledBucket(ItemPredicate),
    UsingItem {
        item: ItemPredicate,
        looking_at: Option<TagOrIdMatcher>,
    },
    UsedTotem(ItemPredicate),
    StackEvent(Option<context::StackPredicate>),
    EnchantedStack {
        item: Option<context::StackPredicate>,
        levels: Option<IntBounds>,
    },
    BrewedPotionContents(Option<context::PotionPredicate>),
    InventoryStackEvent {
        items: Vec<context::StackPredicate>,
        slots: Option<InventorySlotsPredicate>,
    },
    EntityHurtPlayer(DamagePredicate),
    EntityKilledPlayer,
    KilledByEntity {
        entity: Option<ContextPredicate>,
        killing_blow: Option<Box<DamageSourceContextPredicate>>,
    },
    PlayerHurtEntity(DamagePredicate),
    DamageEvent {
        damage: Option<Box<DamageContextPredicate>>,
        entity: Option<ContextPredicate>,
    },
    BredAnimals(BredAnimalsPredicate),
    BreedEntities {
        parent: Option<ContextPredicate>,
        partner: Option<ContextPredicate>,
        child: Option<ContextPredicate>,
    },
    UsedEnderEye,
    EnderEyeDistance(Option<FloatBounds>),
    ItemUsedOnBlock(ItemUsedOnBlockPredicate),
    TargetHit(TargetHitPredicate),
    TargetImpact {
        signal: Option<IntBounds>,
        projectile: Option<ContextPredicate>,
    },
    CuredZombieVillager,
    VillagerTrade,
    AllayDropItemOnBlock(ItemUsedOnBlockPredicate),
    ThrownItemPickedUpByPlayer(EntityPredicate),
    TameAnimal(EntityPredicate),
    TameEntity(ContextPredicate),
    EntityItemEvent {
        entity: Option<ContextPredicate>,
        item: Option<context::StackPredicate>,
    },
    DurabilityChange {
        item: Option<context::StackPredicate>,
        durability: Option<IntBounds>,
        delta: Option<IntBounds>,
    },
    DestroyedBeeNest {
        blocks: Option<TagOrIdMatcher>,
        properties: Vec<(String, String)>,
        item: Option<context::StackPredicate>,
        occupants: Option<IntBounds>,
    },
    EffectsChangeContext {
        effects: MobEffectsPredicate,
        source: Option<ContextPredicate>,
    },
    ConstructBeacon(BeaconPredicate),
    RecipeCrafted(RecipePredicate),
    RecipeCraft {
        recipes: TagOrIdMatcher,
        ingredients: Vec<context::StackPredicate>,
    },
    RecipeUnlocked(RecipePredicate),
    PlayerGeneratesContainerLoot(TagOrIdMatcher),
    EnchantedItem {
        levels: Option<IntBounds>,
    },
    BrewedPotion,
    ItemDurabilityChanged {
        item: ItemPredicate,
        vehicle_type: Option<TagOrIdMatcher>,
    },
    Levitation {
        distance_y: Option<FloatBounds>,
    },
    FallFromHeight {
        distance_y: Option<FloatBounds>,
    },
    FallAfterExplosion {
        distance_y: Option<FloatBounds>,
        cause_entity: Option<String>,
    },
    NetherTravel {
        distance_horizontal: Option<FloatBounds>,
    },
    RideEntityInLava {
        distance_horizontal: Option<FloatBounds>,
        dimension: Option<String>,
        vehicle_type: Option<TagOrIdMatcher>,
    },
    ShotCrossbow(ItemPredicate),
    AvoidVibration,
    BeeNestDestroyed {
        block: Option<String>,
        item: Option<ItemPredicate>,
        num_bees_inside: Option<IntBounds>,
    },
    ChanneledLightning {
        victim_type: Option<String>,
    },
    LightningStrike {
        bystander_type: Option<String>,
        blocks_set_on_fire: Option<i32>,
        distance_max: Option<f64>,
    },
    KillMobNearSculkCatalyst,
    HeroOfTheVillage,
    VoluntaryExile,
    PlayerInteractedWithEntity {
        entity: Option<EntityPredicate>,
        item: Option<ItemPredicate>,
        player: Option<EntityPredicate>,
    },
    ThrownItemPickedUpByEntity {
        entity: Option<EntityPredicate>,
        item: Option<ItemPredicate>,
        player: Option<EntityPredicate>,
    },
    PlayerShearedEquipment {
        entity: Option<EntityPredicate>,
        item: Option<ItemPredicate>,
    },
    StartedRiding(Option<EntityPredicate>),
    SummonedEntity(EntityPredicate),
    EntitySummon(ContextPredicate),
    LightningStrikeContext {
        lightning: Option<Box<ContextPredicate>>,
        bystander: Option<Box<ContextPredicate>>,
    },
    ChanneledLightningVictims(Vec<ContextPredicate>),
    TravelDistance {
        start_position: Option<ContextLocation>,
        distance: Option<Box<[Option<FloatBounds>; 5]>>,
        duration: Option<IntBounds>,
        cause: Option<Box<ContextPredicate>>,
    },
    CrafterRecipeCrafted(String),
    EffectsChanged {
        effects: MobEffectsPredicate,
        source: Option<EntityPredicate>,
    },
    SpearMobs {
        count: Option<i32>,
    },
    Impossible,
    Tick,
    Unsupported {
        conditions: Value,
        paths: Vec<String>,
    },
    Custom {
        trigger: String,
        conditions: Value,
    },
}

#[expect(clippy::too_many_lines, reason = "converting from data enum")]
impl From<crate::advancement_data::AdvancementCondition> for CriterionConditions {
    fn from(cond: crate::advancement_data::AdvancementCondition) -> Self {
        use crate::advancement_data::AdvancementCondition as AC;
        match cond {
            AC::InventoryChanged(ic) => {
                let items = ic.items.iter().map(from_item_condition).collect();
                let slots = ic.slots.map(|s| InventorySlotsPredicate {
                    empty: (s.empty_min.is_some() || s.empty_max.is_some()).then_some(IntBounds {
                        min: s.empty_min,
                        max: s.empty_max,
                    }),
                    full: (s.full_min.is_some() || s.full_max.is_some()).then_some(IntBounds {
                        min: s.full_min,
                        max: s.full_max,
                    }),
                    occupied: (s.occupied_min.is_some() || s.occupied_max.is_some()).then_some(
                        IntBounds {
                            min: s.occupied_min,
                            max: s.occupied_max,
                        },
                    ),
                });
                Self::InventoryChanged(InventoryChangedPredicate { items, slots })
            }
            AC::RecipeUnlocked(r) => Self::RecipeUnlocked(RecipePredicate {
                recipes: vec![r.to_string()],
                match_none: false,
            }),
            AC::RecipeCrafted(r) => Self::RecipeCrafted(RecipePredicate {
                recipes: vec![r.to_string()],
                match_none: false,
            }),
            AC::PlayerGeneratesContainerLoot(lt) => {
                Self::PlayerGeneratesContainerLoot(TagOrIdMatcher {
                    patterns: vec![lt.to_string()],
                    match_none: false,
                })
            }
            AC::ChangedDimension { from, to } => Self::ChangedDimension(DimensionPredicate {
                from: from.map(ToString::to_string),
                to: to.map(ToString::to_string),
            }),
            AC::ConsumeItem(item) => Self::ConsumeItem(ItemPredicate {
                items: Some(TagOrIdMatcher {
                    match_none: false,
                    patterns: item.items.iter().map(ToString::to_string).collect(),
                }),
                count: None,
                durability: None,
                enchantments: Vec::new(),
            }),
            AC::PlacedBlock { block, item } => Self::PlacedBlock(PlacedBlockPredicate {
                block: block.map(|b| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![b.to_string()],
                }),
                item: item.map(|i| ItemPredicate {
                    items: Some(TagOrIdMatcher {
                        match_none: false,
                        patterns: vec![i.to_string()],
                    }),
                    count: None,
                    durability: None,
                    enchantments: Vec::new(),
                }),
            }),
            AC::EnterBlock(b) => Self::EnterBlock(TagOrIdMatcher {
                match_none: false,
                patterns: vec![b.to_string()],
            }),
            AC::SlideDownBlock(b) => Self::SlideDownBlock(TagOrIdMatcher {
                match_none: false,
                patterns: vec![b.to_string()],
            }),
            AC::PlayerKilledEntity(e) => Self::KilledByEntity {
                entity: Some(ContextPredicate::Entity {
                    target: "this".to_owned(),
                    predicate: Some(context_entity_from_condition(&e)),
                }),
                killing_blow: None,
            },
            AC::PlayerKilledEntityWithDamage {
                entity,
                killing_blow,
            } => Self::KilledByEntity {
                entity: Some(ContextPredicate::Entity {
                    target: "this".to_owned(),
                    predicate: Some(context_entity_from_condition(&entity)),
                }),
                killing_blow: Some(Box::new(damage_source_from_condition(&killing_blow))),
            },
            AC::BredAnimals(b) => Self::BredAnimals(BredAnimalsPredicate {
                parent: b.parent.as_ref().map(from_entity_condition),
                partner: b.partner.as_ref().map(from_entity_condition),
                child: b.child.as_ref().map(from_entity_condition),
            }),
            AC::TameAnimal(e) => Self::TameAnimal(from_entity_condition(&e)),
            AC::FilledBucket(item) => Self::FilledBucket(ItemPredicate {
                items: Some(TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![item.to_string()],
                }),
                count: None,
                durability: None,
                enchantments: Vec::new(),
            }),
            AC::FishingRodHooked(item) => Self::FishingRodHooked(ItemPredicate {
                items: Some(TagOrIdMatcher {
                    match_none: false,
                    patterns: item.items.iter().map(ToString::to_string).collect(),
                }),
                count: None,
                durability: None,
                enchantments: Vec::new(),
            }),
            AC::UsingItem { item, looking_at } => Self::UsingItem {
                item: ItemPredicate {
                    items: (!item.items.is_empty() || item.tag.is_some()).then_some(
                        TagOrIdMatcher {
                            match_none: false,
                            patterns: item
                                .items
                                .iter()
                                .map(ToString::to_string)
                                .chain(item.tag.map(|t| {
                                    if t.starts_with('#') {
                                        t.to_string()
                                    } else {
                                        format!("#{t}")
                                    }
                                }))
                                .collect(),
                        },
                    ),
                    count: None,
                    durability: None,
                    enchantments: Vec::new(),
                },
                looking_at: looking_at.map(|l| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![l.to_string()],
                }),
            },
            AC::UsedTotem(item) => Self::UsedTotem(ItemPredicate {
                items: Some(TagOrIdMatcher {
                    match_none: false,
                    patterns: item.items.iter().map(ToString::to_string).collect(),
                }),
                count: None,
                durability: None,
                enchantments: Vec::new(),
            }),
            AC::EntityHurtPlayer(d) => Self::EntityHurtPlayer(DamagePredicate {
                blocked: d.blocked,
                deflector: d.is_projectile,
                is_mace_smash: d.is_mace_smash,
                direct_entity: d.direct_entity.map(ToString::to_string),
                dealt: d.dealt_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
                taken: d.taken_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
            }),
            AC::PlayerHurtEntity(d) => Self::PlayerHurtEntity(DamagePredicate {
                blocked: d.blocked,
                deflector: d.is_projectile,
                is_mace_smash: d.is_mace_smash,
                direct_entity: d.direct_entity.map(ToString::to_string),
                dealt: d.dealt_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
                taken: d.taken_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
            }),
            AC::TargetHit(th) => Self::TargetHit(TargetHitPredicate {
                signal_strength: th.signal_strength.map(|sig| IntBounds {
                    min: Some(i64::from(sig)),
                    max: None,
                }),
                distance: th.distance_min.map(|dist| FloatBounds {
                    min: Some(dist),
                    max: None,
                }),
            }),
            AC::ConstructBeacon(b) => Self::ConstructBeacon(BeaconPredicate {
                level: b.level_min.map(|lvl| IntBounds {
                    min: Some(i64::from(lvl)),
                    max: None,
                }),
            }),
            AC::AllayDropItemOnBlock(c) => {
                Self::AllayDropItemOnBlock(from_item_used_on_block_condition(c))
            }
            AC::ThrownItemPickedUpByPlayer(e) => {
                Self::ThrownItemPickedUpByPlayer(from_entity_condition(&e))
            }
            AC::ItemUsedOnBlock(c) => Self::ItemUsedOnBlock(from_item_used_on_block_condition(c)),
            AC::Location(l) => Self::Location(LocationPredicate {
                x: None,
                y: None,
                z: None,
                biome: l.biome.map(|b| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![b.to_string()],
                }),
                dimension: l.dimension.map(ToString::to_string),
                block: l.block.map(|b| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![b.to_string()],
                }),
                can_see_sky: l.can_see_sky,
                smokey: l.smokey,
                structure: l.structure.map(|structure| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![structure.to_string()],
                }),
                stepping_on: l.stepping_on.map(|b| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![b.to_string()],
                }),
                feet_item: l.feet_item.map(|f| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![f.to_string()],
                }),
            }),
            AC::KilledByArrow {
                victims,
                unique_entity_types_min,
                unique_entity_types_max,
                fired_from_weapon,
            } => Self::ArrowKills {
                victims: victims
                    .iter()
                    .map(|victim| ContextPredicate::Entity {
                        target: "this".to_owned(),
                        predicate: Some(context_entity_from_condition(victim)),
                    })
                    .collect(),
                unique_types: (unique_entity_types_min.is_some()
                    || unique_entity_types_max.is_some())
                .then_some(IntBounds {
                    min: unique_entity_types_min,
                    max: unique_entity_types_max,
                }),
                weapon: fired_from_weapon.as_ref().map(|item| {
                    Box::new(context::StackPredicate::from_item(from_item_condition(
                        item,
                    )))
                }),
            },
            AC::SleptInBed => Self::SleptInBed,
            AC::EntityKilledPlayer => Self::EntityKilledPlayer,
            AC::UsedEnderEye => Self::UsedEnderEye,
            AC::CuredZombieVillager => Self::CuredZombieVillager,
            AC::VillagerTrade => Self::VillagerTrade,
            AC::EnchantedItem => Self::EnchantedItem { levels: None },
            AC::BrewedPotion => Self::BrewedPotion,
            AC::ItemDurabilityChanged { item, vehicle_type } => Self::ItemDurabilityChanged {
                item: ItemPredicate {
                    items: (!item.items.is_empty() || item.tag.is_some()).then_some(
                        TagOrIdMatcher {
                            match_none: false,
                            patterns: item
                                .items
                                .iter()
                                .map(ToString::to_string)
                                .chain(item.tag.map(|t| {
                                    if t.starts_with('#') {
                                        t.to_string()
                                    } else {
                                        format!("#{t}")
                                    }
                                }))
                                .collect(),
                        },
                    ),
                    count: None,
                    durability: None,
                    enchantments: Vec::new(),
                },
                vehicle_type: vehicle_type.map(|v| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![v.to_string()],
                }),
            },
            AC::Levitation { distance_y_min } => Self::Levitation {
                distance_y: distance_y_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
            },
            AC::FallFromHeight { distance_y_min } => Self::FallFromHeight {
                distance_y: distance_y_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
            },
            AC::FallAfterExplosion {
                distance_y_min,
                cause_entity,
            } => Self::FallAfterExplosion {
                distance_y: distance_y_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
                cause_entity: cause_entity.map(ToString::to_string),
            },
            AC::NetherTravel {
                distance_horizontal_min,
            } => Self::NetherTravel {
                distance_horizontal: distance_horizontal_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
            },
            AC::RideEntityInLava {
                distance_horizontal_min,
                dimension,
                vehicle_type,
            } => Self::RideEntityInLava {
                distance_horizontal: distance_horizontal_min.map(|min| FloatBounds {
                    min: Some(min),
                    max: None,
                }),
                dimension: dimension.map(ToString::to_string),
                vehicle_type: vehicle_type.map(|v| TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![v.to_string()],
                }),
            },
            AC::ShotCrossbow(item) => Self::ShotCrossbow(ItemPredicate {
                items: Some(TagOrIdMatcher {
                    match_none: false,
                    patterns: item.items.iter().map(ToString::to_string).collect(),
                }),
                count: None,
                durability: None,
                enchantments: Vec::new(),
            }),
            AC::AvoidVibration => Self::AvoidVibration,
            AC::BeeNestDestroyed {
                block,
                item,
                num_bees_inside,
            } => Self::BeeNestDestroyed {
                block: block.map(ToString::to_string),
                item: item.as_ref().map(from_item_condition),
                num_bees_inside: num_bees_inside.map(|n| IntBounds {
                    min: Some(i64::from(n)),
                    max: Some(i64::from(n)),
                }),
            },
            AC::ChanneledLightning { victim_type } => Self::ChanneledLightning {
                victim_type: victim_type.map(ToString::to_string),
            },
            AC::LightningStrike {
                bystander_type,
                blocks_set_on_fire,
                distance_max,
            } => Self::LightningStrike {
                bystander_type: bystander_type.map(ToString::to_string),
                blocks_set_on_fire,
                distance_max,
            },
            AC::KillMobNearSculkCatalyst => Self::KillMobNearSculkCatalyst,
            AC::HeroOfTheVillage => Self::HeroOfTheVillage,
            AC::PlayerInteractedWithEntity {
                entity,
                item,
                player,
            } => Self::PlayerInteractedWithEntity {
                entity: entity.as_ref().map(from_entity_condition),
                item: item.as_ref().map(from_item_condition),
                player: player.as_ref().map(from_entity_condition),
            },
            AC::ThrownItemPickedUpByEntity {
                entity,
                item,
                player,
            } => Self::ThrownItemPickedUpByEntity {
                entity: entity.as_ref().map(from_entity_condition),
                item: item.as_ref().map(from_item_condition),
                player: player.as_ref().map(from_entity_condition),
            },
            AC::PlayerShearedEquipment { entity, item } => Self::PlayerShearedEquipment {
                entity: entity.as_ref().map(from_entity_condition),
                item: item.as_ref().map(from_item_condition),
            },
            AC::StartedRiding(p) => Self::StartedRiding(p.as_ref().map(from_entity_condition)),
            AC::SummonedEntity(e) => Self::SummonedEntity(from_entity_condition(&e)),
            AC::CrafterRecipeCrafted(r) => Self::CrafterRecipeCrafted(r.to_string()),
            AC::EffectsChanged { effects, source } => Self::EffectsChanged {
                effects: MobEffectsPredicate {
                    effects: effects
                        .iter()
                        .map(|effect| MobEffectPredicate {
                            effect: effect.effect.to_string(),
                            amplifier: int_bounds(effect.amplifier_min, effect.amplifier_max),
                            duration: int_bounds(effect.duration_min, effect.duration_max),
                            ambient: effect.ambient,
                            visible: effect.visible,
                        })
                        .collect(),
                },
                source: source.as_ref().map(from_entity_condition),
            },
            AC::SpearMobs { count } => Self::SpearMobs { count },
            AC::Impossible => Self::Impossible,
            AC::Empty | AC::Tick => Self::Tick,
            AC::Custom(raw) => Self::parse("", raw),
        }
    }
}

fn int_bounds(min: Option<i32>, max: Option<i32>) -> Option<IntBounds> {
    (min.is_some() || max.is_some()).then_some(IntBounds {
        min: min.map(i64::from),
        max: max.map(i64::from),
    })
}

fn from_entity_condition(e: &crate::advancement_data::EntityCondition) -> EntityPredicate {
    let mut patterns = Vec::new();
    if let Some(t) = e.entity_type {
        patterns.push(t.to_string());
    }
    if let Some(t) = e.tag {
        let tag_str = if t.starts_with('#') {
            t.to_string()
        } else {
            format!("#{t}")
        };
        patterns.push(tag_str);
    }
    let mut vpatterns = Vec::new();
    if let Some(vt) = e.vehicle_type {
        vpatterns.push(vt.to_string());
    }
    if let Some(vt) = e.vehicle_tag {
        let tag_str = if vt.starts_with('#') {
            vt.to_string()
        } else {
            format!("#{vt}")
        };
        vpatterns.push(tag_str);
    }
    let passenger_type = e.passenger_type.map(|pt| TagOrIdMatcher {
        match_none: false,
        patterns: vec![pt.to_string()],
    });
    let looking_at = e.looking_at.map(|l| TagOrIdMatcher {
        match_none: false,
        patterns: vec![l.to_string()],
    });
    let feet_item = e.feet_item.map(|f| TagOrIdMatcher {
        match_none: false,
        patterns: vec![f.to_string()],
    });

    EntityPredicate {
        entity_type: (!patterns.is_empty()).then_some(TagOrIdMatcher {
            match_none: false,
            patterns,
        }),
        distance_horizontal: float_bounds(e.distance_horizontal_min, e.distance_horizontal_max),
        distance_absolute: float_bounds(e.distance_absolute_min, e.distance_absolute_max),
        is_baby: e.is_baby,
        vehicle_type: (!vpatterns.is_empty()).then_some(TagOrIdMatcher {
            match_none: false,
            patterns: vpatterns,
        }),
        passenger_type,
        stepping_on: e.stepping_on.map(ToString::to_string),
        looking_at,
        feet_item,
        safe_armor_disallowed: e.safe_armor_disallowed,
        all_of: Vec::new(),
        any_of: None,
    }
}

fn context_entity_from_condition(e: &crate::advancement_data::EntityCondition) -> ContextEntity {
    let mut parts = Vec::new();
    let mut types = Vec::new();
    if let Some(entity_type) = e.entity_type {
        types.push(entity_type.to_string());
    }
    if let Some(tag) = e.tag {
        types.push(if tag.starts_with('#') {
            tag.to_string()
        } else {
            format!("#{tag}")
        });
    }
    if !types.is_empty() {
        parts.push(EntityPart::Types(TagOrIdMatcher {
            match_none: false,
            patterns: types,
        }));
    }
    let horizontal = float_bounds(e.distance_horizontal_min, e.distance_horizontal_max);
    let absolute = float_bounds(e.distance_absolute_min, e.distance_absolute_max);
    if horizontal.is_some() || absolute.is_some() {
        parts.push(EntityPart::Distance([
            None, None, None, horizontal, absolute,
        ]));
    }
    if let Some(is_baby) = e.is_baby {
        parts.push(EntityPart::Flags(vec![(EntityFlag::Baby, is_baby)]));
    }
    if let Some(vehicle_type) = e.vehicle_type.map(str::to_string).or_else(|| {
        e.vehicle_tag.map(|tag| {
            if tag.starts_with('#') {
                tag.to_string()
            } else {
                format!("#{tag}")
            }
        })
    }) {
        parts.push(EntityPart::Vehicle(Box::new(ContextEntity(vec![
            EntityPart::Types(TagOrIdMatcher {
                match_none: false,
                patterns: vec![vehicle_type],
            }),
        ]))));
    }
    if let Some(passenger_type) = e.passenger_type {
        parts.push(EntityPart::Passenger(Box::new(ContextEntity(vec![
            EntityPart::Types(TagOrIdMatcher {
                match_none: false,
                patterns: vec![passenger_type.to_string()],
            }),
        ]))));
    }
    let location = |block: &str| ContextLocation {
        position: [None, None, None],
        dimension: None,
        biomes: None,
        structures: None,
        smokey: None,
        light: None,
        can_see_sky: None,
        block: Some(ContextBlock {
            blocks: Some(TagOrIdMatcher {
                match_none: false,
                patterns: vec![block.to_string()],
            }),
            properties: Vec::new(),
        }),
    };
    if let Some(stepping_on) = e.stepping_on {
        parts.push(EntityPart::SteppingOn(location(stepping_on)));
    }
    if let Some(looking_at) = e.looking_at {
        parts.push(EntityPart::PlayerLookingAt(Some(Box::new(ContextEntity(
            vec![EntityPart::Types(TagOrIdMatcher {
                match_none: false,
                patterns: vec![looking_at.to_string()],
            })],
        )))));
    }
    if let Some(feet_item) = e.feet_item {
        parts.push(EntityPart::Equipment(vec![EquipmentRequirement {
            slot: crate::data_component_impl::EquipmentSlot::FEET,
            predicate: context::StackPredicate::from_items(TagOrIdMatcher {
                match_none: false,
                patterns: vec![feet_item.to_string()],
            }),
        }]));
    }
    ContextEntity(parts)
}

fn damage_source_from_condition(
    condition: &crate::advancement_data::DamageSourceCondition,
) -> DamageSourceContextPredicate {
    DamageSourceContextPredicate {
        tags: condition
            .tags
            .iter()
            .map(|(pattern, expected)| (vec![(*pattern).to_string()], *expected))
            .collect(),
        direct_entity: condition.direct_entity.map(|pattern| {
            ContextEntity(vec![EntityPart::Types(TagOrIdMatcher {
                match_none: false,
                patterns: vec![pattern.to_string()],
            })])
        }),
        source_entity: None,
        is_direct: None,
    }
}

fn float_bounds(min: Option<f64>, max: Option<f64>) -> Option<FloatBounds> {
    (min.is_some() || max.is_some()).then_some(FloatBounds { min, max })
}

fn from_item_used_on_block_condition(
    c: &crate::advancement_data::ItemUsedOnBlockCondition,
) -> ItemUsedOnBlockPredicate {
    let mut block_patterns: Vec<String> = c.blocks.iter().map(ToString::to_string).collect();
    if let Some(tag) = c.block_tag {
        let tag_str = if tag.starts_with('#') {
            tag.to_string()
        } else {
            format!("#{tag}")
        };
        block_patterns.push(tag_str);
    }
    let mut item_patterns: Vec<String> = c.items.iter().map(ToString::to_string).collect();
    if let Some(tag) = c.item_tag {
        let tag_str = if tag.starts_with('#') {
            tag.to_string()
        } else {
            format!("#{tag}")
        };
        item_patterns.push(tag_str);
    }
    ItemUsedOnBlockPredicate {
        blocks: (!block_patterns.is_empty()).then_some(TagOrIdMatcher {
            match_none: false,
            patterns: block_patterns,
        }),
        items: (!item_patterns.is_empty()).then_some(TagOrIdMatcher {
            match_none: false,
            patterns: item_patterns,
        }),
        state_key: c.state_key.map(ToString::to_string),
        state_value: c.state_value.map(ToString::to_string),
        smokey: c.smokey,
        biome: c.biome.map(ToString::to_string),
    }
}

fn from_item_condition(i: &crate::advancement_data::ItemCondition) -> ItemPredicate {
    let mut patterns: Vec<String> = i.items.iter().map(ToString::to_string).collect();
    if let Some(t) = i.tag {
        let tag_str = if t.starts_with('#') {
            t.to_string()
        } else {
            format!("#{t}")
        };
        patterns.push(tag_str);
    }
    ItemPredicate {
        items: if patterns.is_empty() {
            None
        } else {
            Some(TagOrIdMatcher {
                match_none: false,
                patterns,
            })
        },
        count: (i.count_min.is_some() || i.count_max.is_some()).then_some(IntBounds {
            min: i.count_min,
            max: i.count_max,
        }),
        durability: (i.durability_min.is_some() || i.durability_max.is_some()).then_some(
            IntBounds {
                min: i.durability_min,
                max: i.durability_max,
            },
        ),
        enchantments: i
            .enchantments
            .iter()
            .map(|e| EnchantmentPredicate {
                enchantments: Some(TagOrIdMatcher {
                    match_none: false,
                    patterns: vec![e.enchantment.to_string()],
                }),
                levels: Some(IntBounds {
                    min: e.min_level.map(i64::from),
                    max: e.max_level.map(i64::from),
                }),
            })
            .collect(),
    }
}

fn parse_entity_pred(val: &Value) -> EntityPredicate {
    // A list of loot conditions: one is read like the single form, several must all match.
    if let Value::Array(conditions) = val {
        return match conditions.as_slice() {
            [] => EntityPredicate::default(),
            [condition] => parse_entity_pred(condition),
            _ => EntityPredicate {
                all_of: conditions.iter().map(parse_entity_pred).collect(),
                ..EntityPredicate::default()
            },
        };
    }
    let condition = val
        .get("type")
        .or_else(|| val.get("condition"))
        .and_then(Value::as_str);
    if let Some(terms) = val.get("terms") {
        match condition {
            // `all_of` holds the same list as the plain list form.
            Some("minecraft:all_of") => return parse_entity_pred(terms),
            Some("minecraft:any_of") => {
                return EntityPredicate {
                    any_of: Some(terms.as_array().map_or_else(Vec::new, |terms| {
                        terms.iter().map(parse_entity_pred).collect()
                    })),
                    ..EntityPredicate::default()
                };
            }
            _ => {}
        }
    }
    val.get("predicate").map_or_else(
        || {
            val.get("entity").map_or_else(
                || EntityPredicate::from_value(val),
                |p| {
                    if p.is_object() {
                        EntityPredicate::from_value(p.get("predicate").unwrap_or(p))
                    } else {
                        EntityPredicate::from_value(val)
                    }
                },
            )
        },
        EntityPredicate::from_value,
    )
}

fn parse_item_pred(val: &Value) -> ItemPredicate {
    val.get("item")
        .map_or_else(|| ItemPredicate::from_value(val), ItemPredicate::from_value)
}

impl CriterionConditions {
    #[must_use]
    pub fn parse(trigger: &str, json_str: &str) -> Self {
        match serde_json::from_str(json_str) {
            Ok(value) => Self::from_value(trigger, &value),
            Err(_) => Self::Unsupported {
                conditions: Value::String(json_str.to_owned()),
                paths: vec!["$".to_owned()],
            },
        }
    }

    #[expect(clippy::too_many_lines, reason = "legacy trigger adapter")]
    fn from_value(trigger: &str, val: &Value) -> Self {
        match trigger {
            "minecraft:inventory_changed" => {
                Self::InventoryChanged(InventoryChangedPredicate::from_value(val))
            }
            "minecraft:location" => Self::Location(LocationPredicate::from_value(val)),
            "minecraft:player_killed_entity" => {
                Self::PlayerKilledEntity(KilledEntityPredicate::from_value(val))
            }
            "minecraft:killed_by_arrow" => Self::KilledByArrow,
            "minecraft:changed_dimension" => {
                Self::ChangedDimension(DimensionPredicate::from_value(val))
            }
            "minecraft:slept_in_bed" => Self::SleptInBed,
            "minecraft:consume_item" => Self::ConsumeItem(parse_item_pred(val)),
            "minecraft:placed_block" => Self::PlacedBlock(PlacedBlockPredicate::from_value(val)),
            "minecraft:enter_block" => {
                let block = val
                    .get("blocks")
                    .or_else(|| val.get("block"))
                    .and_then(TagOrIdMatcher::from_value)
                    .unwrap_or_default();
                Self::EnterBlock(block)
            }
            "minecraft:slide_down_block" => {
                let block = val
                    .get("blocks")
                    .or_else(|| val.get("block"))
                    .and_then(TagOrIdMatcher::from_value)
                    .unwrap_or_default();
                Self::SlideDownBlock(block)
            }
            "minecraft:fishing_rod_hooked" => Self::FishingRodHooked(parse_item_pred(val)),
            "minecraft:filled_bucket" => Self::FilledBucket(parse_item_pred(val)),
            "minecraft:using_item" => {
                let looking_at = val
                    .get("player")
                    .and_then(|p| p.get("predicate"))
                    .and_then(|pred| pred.get("minecraft:type_specific/player"))
                    .and_then(|p| p.get("looking_at"))
                    .and_then(|l| l.get("minecraft:entity_type").or_else(|| l.get("type")))
                    .and_then(TagOrIdMatcher::from_value);
                Self::UsingItem {
                    item: parse_item_pred(val),
                    looking_at,
                }
            }
            "minecraft:used_totem" => Self::UsedTotem(parse_item_pred(val)),
            "minecraft:entity_hurt_player" => {
                Self::EntityHurtPlayer(DamagePredicate::from_value(val))
            }
            "minecraft:entity_killed_player" => Self::EntityKilledPlayer,
            "minecraft:player_hurt_entity" => {
                Self::PlayerHurtEntity(DamagePredicate::from_value(val))
            }
            "minecraft:bred_animals" => Self::BredAnimals(BredAnimalsPredicate::from_value(val)),
            "minecraft:used_ender_eye" => Self::UsedEnderEye,
            "minecraft:item_used_on_block" => {
                Self::ItemUsedOnBlock(ItemUsedOnBlockPredicate::from_value(val))
            }
            "minecraft:target_hit" => Self::TargetHit(TargetHitPredicate::from_value(val)),
            "minecraft:cured_zombie_villager" => Self::CuredZombieVillager,
            "minecraft:villager_trade" => Self::VillagerTrade,
            "minecraft:allay_drop_item_on_block" => {
                Self::AllayDropItemOnBlock(ItemUsedOnBlockPredicate::from_value(val))
            }
            "minecraft:thrown_item_picked_up_by_player" => {
                Self::ThrownItemPickedUpByPlayer(parse_entity_pred(val))
            }
            "minecraft:tame_animal" => Self::TameAnimal(parse_entity_pred(val)),
            "minecraft:construct_beacon" => Self::ConstructBeacon(BeaconPredicate::from_value(val)),
            "minecraft:recipe_crafted" => Self::RecipeCrafted(RecipePredicate::from_value(val)),
            "minecraft:recipe_unlocked" => Self::RecipeUnlocked(RecipePredicate::from_value(val)),
            "minecraft:player_generates_container_loot" => {
                let mut tables = val
                    .get("loot_tables")
                    .and_then(TagOrIdMatcher::from_value)
                    .unwrap_or_default();
                // Inline holders have no resource key, including a nonempty list of only inline tables.
                tables.match_none = true;
                Self::PlayerGeneratesContainerLoot(tables)
            }
            "minecraft:enchanted_item" => Self::EnchantedItem {
                levels: val.get("levels").and_then(IntBounds::from_value),
            },
            "minecraft:brewed_potion" => Self::BrewedPotion,
            "minecraft:item_durability_changed" => {
                let vehicle_type = val
                    .get("player")
                    .and_then(|p| p.get("predicate"))
                    .and_then(|pred| {
                        pred.get("minecraft:vehicle")
                            .or_else(|| pred.get("vehicle"))
                    })
                    .and_then(|v| v.get("minecraft:entity_type").or_else(|| v.get("type")))
                    .and_then(TagOrIdMatcher::from_value);
                Self::ItemDurabilityChanged {
                    item: parse_item_pred(val),
                    vehicle_type,
                }
            }
            "minecraft:levitation" => Self::Levitation {
                distance_y: val
                    .get("distance")
                    .and_then(|d| d.get("y"))
                    .and_then(|y| y.get("min"))
                    .and_then(Value::as_f64)
                    .map(|min| FloatBounds {
                        min: Some(min),
                        max: None,
                    }),
            },
            "minecraft:fall_from_height" => Self::FallFromHeight {
                distance_y: val
                    .get("distance")
                    .and_then(|d| d.get("y"))
                    .and_then(|y| y.get("min"))
                    .and_then(Value::as_f64)
                    .map(|min| FloatBounds {
                        min: Some(min),
                        max: None,
                    }),
            },
            "minecraft:fall_after_explosion" => Self::FallAfterExplosion {
                distance_y: val
                    .get("distance")
                    .and_then(|d| d.get("y"))
                    .and_then(|y| y.get("min"))
                    .and_then(Value::as_f64)
                    .map(|min| FloatBounds {
                        min: Some(min),
                        max: None,
                    }),
                cause_entity: val
                    .get("cause")
                    .and_then(|c| c.get("predicate"))
                    .and_then(|p| {
                        p.get("minecraft:entity_type")
                            .or_else(|| p.get("entity_type"))
                    })
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            },
            "minecraft:nether_travel" => Self::NetherTravel {
                distance_horizontal: val
                    .get("distance")
                    .and_then(|d| d.get("horizontal"))
                    .and_then(|h| h.get("min"))
                    .and_then(Value::as_f64)
                    .map(|min| FloatBounds {
                        min: Some(min),
                        max: None,
                    }),
            },
            "minecraft:ride_entity_in_lava" => {
                let distance_horizontal = val
                    .get("distance")
                    .and_then(|d| d.get("horizontal"))
                    .and_then(|h| h.get("min"))
                    .and_then(Value::as_f64)
                    .map(|min| FloatBounds {
                        min: Some(min),
                        max: None,
                    });
                let dimension = val
                    .get("player")
                    .and_then(|p| p.get("predicate"))
                    .and_then(|pred| {
                        pred.get("minecraft:location")
                            .or_else(|| pred.get("location"))
                    })
                    .and_then(|l| l.get("dimension"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let vehicle_type = val
                    .get("player")
                    .and_then(|p| p.get("predicate"))
                    .and_then(|pred| {
                        pred.get("minecraft:vehicle")
                            .or_else(|| pred.get("vehicle"))
                    })
                    .and_then(|v| v.get("minecraft:entity_type").or_else(|| v.get("type")))
                    .and_then(TagOrIdMatcher::from_value);
                Self::RideEntityInLava {
                    distance_horizontal,
                    dimension,
                    vehicle_type,
                }
            }
            "minecraft:shot_crossbow" => Self::ShotCrossbow(parse_item_pred(val)),
            "minecraft:avoid_vibration" => Self::AvoidVibration,
            "minecraft:bee_nest_destroyed" => Self::BeeNestDestroyed {
                block: val
                    .get("blocks")
                    .or_else(|| val.get("block"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                item: val.get("item").map(ItemPredicate::from_value),
                num_bees_inside: val.get("num_bees_inside").and_then(IntBounds::from_value),
            },
            "minecraft:channeled_lightning" => Self::ChanneledLightning {
                victim_type: val
                    .get("victims")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|e| e.get("predicate"))
                    .and_then(|p| {
                        p.get("minecraft:entity_type")
                            .or_else(|| p.get("entity_type"))
                    })
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            },
            "minecraft:lightning_strike" => {
                let bystander_type = val
                    .get("bystander")
                    .and_then(|b| b.get("predicate"))
                    .and_then(|p| {
                        p.get("minecraft:entity_type")
                            .or_else(|| p.get("entity_type"))
                    })
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let blocks_set_on_fire = val
                    .get("lightning")
                    .and_then(|l| l.get("predicate"))
                    .and_then(|p| p.get("minecraft:type_specific/lightning"))
                    .and_then(|t| t.get("blocks_set_on_fire"))
                    .and_then(Value::as_i64)
                    .map(|v| v as i32);
                let distance_max = val
                    .get("lightning")
                    .and_then(|l| l.get("predicate"))
                    .and_then(|p| p.get("minecraft:distance"))
                    .and_then(|d| d.get("absolute"))
                    .and_then(|a| a.get("max"))
                    .and_then(Value::as_f64);
                Self::LightningStrike {
                    bystander_type,
                    blocks_set_on_fire,
                    distance_max,
                }
            }
            "minecraft:kill_mob_near_sculk_catalyst" => Self::KillMobNearSculkCatalyst,
            "minecraft:hero_of_the_village" => Self::HeroOfTheVillage,
            "minecraft:voluntary_exile" => Self::VoluntaryExile,
            "minecraft:player_interacted_with_entity" => Self::PlayerInteractedWithEntity {
                entity: val.get("entity").map(parse_entity_pred),
                item: val.get("item").map(parse_item_pred),
                player: val.get("player").map(parse_entity_pred),
            },
            "minecraft:thrown_item_picked_up_by_entity" => Self::ThrownItemPickedUpByEntity {
                entity: val.get("entity").map(parse_entity_pred),
                item: val.get("item").map(parse_item_pred),
                player: val.get("player").map(parse_entity_pred),
            },
            "minecraft:player_sheared_equipment" => Self::PlayerShearedEquipment {
                entity: val.get("entity").map(parse_entity_pred),
                item: val.get("item").map(parse_item_pred),
            },
            "minecraft:started_riding" => {
                let player = val.get("player").map(parse_entity_pred);
                Self::StartedRiding(player)
            }
            "minecraft:summoned_entity" => Self::SummonedEntity(parse_entity_pred(val)),
            "minecraft:crafter_recipe_crafted" => Self::CrafterRecipeCrafted(
                val.get("recipes")
                    .or_else(|| val.get("recipe"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            ),
            "minecraft:effects_changed" => Self::EffectsChanged {
                effects: MobEffectsPredicate::from_value(
                    val.get("effects").unwrap_or(&Value::Null),
                ),
                source: val.get("source").map(parse_entity_pred),
            },
            "minecraft:spear_mobs" => Self::SpearMobs {
                count: val.get("count").and_then(Value::as_i64).map(|v| v as i32),
            },
            "minecraft:impossible" => Self::Impossible,
            "minecraft:tick" => Self::Tick,
            _ => Self::Custom {
                trigger: trigger.to_string(),
                conditions: val.clone(),
            },
        }
    }
}

// Backward-compatible standalone matching functions

/// Matches an individual item predicate.
#[must_use]
pub fn matches_item(
    item_pred: &Value,
    item_key: &str,
    count: u32,
    enchantments: &[(&str, u32)],
) -> bool {
    ItemPredicate::from_value(item_pred).matches(item_key, count, enchantments)
}

/// Evaluates conditions for `minecraft:inventory_changed`.
#[must_use]
pub fn matches_inventory_condition(
    cond: &Value,
    inventory: &[InventoryItemSnapshot<'_>],
    slots_full: usize,
    slots_empty: usize,
    slots_occupied: usize,
) -> bool {
    InventoryChangedPredicate::from_value(cond).matches(
        inventory,
        slots_full,
        slots_empty,
        slots_occupied,
    )
}

/// Evaluates conditions for `minecraft:location`.
///
/// Compatibility wrapper for callers without world/structure context. Active advancement and loot
/// evaluation use `ContextLocation` and `LocationPredicate::matches_with_structure` instead.
#[expect(
    clippy::too_many_arguments,
    reason = "location condition has many properties"
)]
#[must_use]
pub fn matches_location_condition(
    cond: &Value,
    pos: (f64, f64, f64),
    biome: Option<&str>,
    dimension: Option<&str>,
    _features: &[&str],
    can_see_sky: Option<bool>,
    step_block: Option<&str>,
    feet_item: Option<&str>,
    _is_sneaking: bool,
) -> bool {
    LocationPredicate::from_value(cond).matches(
        pos,
        biome,
        dimension,
        step_block,
        can_see_sky,
        None,
        step_block,
        feet_item,
    )
}

/// Evaluates conditions for `minecraft:player_killed_entity`.
#[must_use]
pub fn matches_entity_condition(
    cond: &Value,
    entity_key: &str,
    target_type: &str,
    distance: Option<f64>,
    _location: Option<(&str, (f64, f64, f64))>,
    is_baby: Option<bool>,
    _variant: Option<&str>,
) -> bool {
    let pred_val = cond.get(entity_key).unwrap_or(cond);
    EntityPredicate::from_value(pred_val).matches(target_type, distance, is_baby)
}

/// Evaluates conditions for `minecraft:entity_hurt_player` and `minecraft:player_hurt_entity`.
///
/// Compatibility wrapper for callers that only have one damage amount. Active event dispatch uses
/// `DamagePredicate::matches_with_damage` with separate dealt and taken amounts.
#[must_use]
pub fn matches_damage_condition(
    cond: &Value,
    is_blocked: bool,
    is_deflector: bool,
    damage: Option<f64>,
) -> bool {
    DamagePredicate::from_value(cond).matches(is_blocked, is_deflector, damage)
}

/// Evaluates conditions for `minecraft:placed_block` and `minecraft:item_used_on_block`.
#[must_use]
pub fn matches_placed_block_condition(cond: &Value, block_id: &str, item_id: Option<&str>) -> bool {
    PlacedBlockPredicate::from_value(cond).matches(block_id, item_id)
}

/// Evaluates conditions for `minecraft:changed_dimension`.
#[must_use]
pub fn matches_dimension_condition(cond: &Value, from: Option<&str>, to: &str) -> bool {
    DimensionPredicate::from_value(cond).matches(from, to)
}

/// Evaluates conditions for `minecraft:recipe_unlocked` and `minecraft:recipe_crafted`.
#[must_use]
pub fn matches_recipe_condition(cond: &Value, recipe_id: &str) -> bool {
    RecipePredicate::from_value(cond).matches(recipe_id)
}

/// Evaluates conditions for `minecraft:consume_item`, `minecraft:filled_bucket`, `minecraft:fishing_rod_hooked`, `minecraft:used_totem`.
#[must_use]
pub fn matches_item_condition(cond: &Value, item_key: &str) -> bool {
    ItemPredicate::from_value(cond).matches(item_key, 1, &[])
}

/// Evaluates conditions for `minecraft:target_hit`.
#[must_use]
pub fn matches_target_hit_condition(cond: &Value, signal: i32, distance: Option<f64>) -> bool {
    TargetHitPredicate::from_value(cond).matches(signal, distance)
}

/// Evaluates conditions for `minecraft:construct_beacon`.
#[must_use]
pub fn matches_beacon_condition(cond: &Value, level: i32) -> bool {
    BeaconPredicate::from_value(cond).matches(level)
}

/// Evaluates conditions for `minecraft:enter_block` and `minecraft:slide_down_block`.
#[must_use]
pub fn matches_enter_block_condition(cond: &Value, block_id: &str) -> bool {
    TagOrIdMatcher::from_value(cond).is_none_or(|m| m.matches(RegistryKey::Block, block_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn enchantment_selector_accepts_any_listed_enchantment() {
        let predicate = ItemPredicate::from_value(&json!({
            "predicates": { "minecraft:enchantments": [{
                "enchantments": ["minecraft:fortune", "minecraft:silk_touch"]
            }]}
        }));
        assert!(!predicate.matches("diamond_pickaxe", 1, &[]));
        assert!(!predicate.matches("diamond_pickaxe", 1, &[("efficiency", 2)]));
        assert!(predicate.matches("diamond_pickaxe", 1, &[("silk_touch", 1)]));
    }

    #[test]
    fn enchantment_levels_match_exact_values_and_bounded_ranges() {
        for (levels, first) in [(json!(3), 3), (json!({"min": 1, "max": 3}), 1)] {
            let predicate = ItemPredicate::from_value(&json!({
                "predicates": { "minecraft:enchantments": [{
                    "enchantments": "minecraft:fortune", "levels": levels
                }]}
            }));
            let matches =
                |level| predicate.matches("diamond_pickaxe", 1, &[("minecraft:fortune", level)]);
            assert!(!matches(first - 1));
            assert!(matches(first));
            assert!(matches(3));
            assert!(!matches(4));
        }
    }

    #[test]
    fn recipe_holder_sets_keep_named_alternatives_without_matching_empty_sets() {
        for trigger in [
            "minecraft:recipe_crafted",
            "minecraft:crafter_recipe_crafted",
            "minecraft:recipe_unlocked",
        ] {
            for (holders, expected) in [
                (json!(["test:recipe", {"type":"crafting_shapeless"}]), true),
                (json!([{"type":"crafting_shapeless"}]), false),
                (json!([]), false),
            ] {
                let compiled = CriterionConditions::compile(trigger, &json!({"recipes": holders}));
                assert!(compiled.is_supported(), "{trigger}: {compiled:?}");
                let matched = match compiled {
                    CriterionConditions::RecipeCraft { recipes, .. } => {
                        recipes.matches_identifier("test:recipe")
                    }
                    CriterionConditions::RecipeUnlocked(recipe) => recipe.matches("test:recipe"),
                    other => panic!("Unexpected recipe matcher: {other:?}"),
                };
                assert_eq!(matched, expected, "{trigger}");
            }
        }
    }

    #[test]
    fn single_inventory_predicate_uses_only_changed_stack() {
        let predicate = InventoryChangedPredicate::from_value(
            &json!({"items":[{"items":"minecraft:diamond", "count":{"min":2}}]}),
        );
        let inventory = [("minecraft:diamond", 4, &[][..])];
        assert!(!predicate.matches_changed(
            &inventory,
            Some(("minecraft:stone", 4, &[])),
            0,
            35,
            1
        ));
        assert!(!predicate.matches_changed(
            &inventory,
            Some(("minecraft:diamond", 1, &[])),
            0,
            35,
            1
        ));
        assert!(predicate.matches_changed(
            &inventory,
            Some(("minecraft:diamond", 2, &[])),
            0,
            35,
            1
        ));
        assert!(!predicate.matches_changed(&inventory, None, 0, 35, 1));
    }

    #[test]
    fn multiple_inventory_predicates_can_match_the_same_stack() {
        let predicate = InventoryChangedPredicate::from_value(&json!({
            "items": [
                {"items": "minecraft:diamond"},
                {"items": "minecraft:diamond", "count": {"min": 2}}
            ]
        }));
        let inventory = [("minecraft:diamond", 2, &[][..])];
        assert!(predicate.matches(&inventory, 0, 35, 1));

        let predicate = InventoryChangedPredicate::from_value(&json!({
            "items": [
                {"items": "minecraft:diamond"},
                {"items": "minecraft:emerald"}
            ]
        }));
        assert!(!predicate.matches(&inventory, 0, 35, 1));
    }

    #[test]
    fn blowback_requires_the_breeze_wind_charge_and_projectile_damage() -> Result<(), &'static str>
    {
        let definition = crate::advancement::Advancement::ADVENTURE_BLOWBACK;
        let conditions = CriterionConditions::from(definition.criteria_definitions[0].conditions);
        let CriterionConditions::KilledByEntity {
            entity,
            killing_blow,
        } = conditions
        else {
            return Err("Blowback must use the player killed entity trigger");
        };
        assert!(entity.is_some());
        let blow = killing_blow.ok_or("Blowback must constrain the killing blow")?;
        assert_eq!(
            blow.tags,
            vec![(vec!["#minecraft:is_projectile".to_owned()], true)]
        );
        assert!(matches!(
            &blow.direct_entity,
            Some(ContextEntity(parts)) if matches!(parts.as_slice(), [EntityPart::Types(types)]
                if types.patterns == ["minecraft:breeze_wind_charge"])
        ));
        Ok(())
    }

    #[test]
    fn matches_id_works() {
        assert!(matches_id("minecraft:stone", "stone"));
        assert!(matches_id("stone", "minecraft:stone"));
        assert!(matches_id("minecraft:stone", "minecraft:stone"));
        assert!(!matches_id("minecraft:stone", "minecraft:dirt"));
    }

    #[test]
    fn matches_int_bounds_works() {
        assert!(matches_int_bounds(&json!(5), 5));
        assert!(!matches_int_bounds(&json!(5), 4));
        assert!(matches_int_bounds(&json!({"min": 1, "max": 10}), 5));
        assert!(matches_int_bounds(&json!({"min": 5}), 5));
        assert!(matches_int_bounds(&json!({"min": 5}), 10));
        assert!(!matches_int_bounds(&json!({"min": 5}), 4));
        assert!(matches_int_bounds(&json!({"max": 5}), 5));
        assert!(!matches_int_bounds(&json!({"max": 5}), 6));
    }

    #[test]
    fn matches_item_predicate_works() {
        let pred = json!({
            "items": "minecraft:stone_pickaxe",
            "count": {"min": 1}
        });
        assert!(matches_item(&pred, "stone_pickaxe", 1, &[]));
        assert!(matches_item(&pred, "minecraft:stone_pickaxe", 2, &[]));
        assert!(!matches_item(&pred, "iron_pickaxe", 1, &[]));

        // Array of items
        let pred_arr = json!({
            "items": ["minecraft:stone", "minecraft:cobblestone"]
        });
        assert!(matches_item(&pred_arr, "stone", 1, &[]));
        assert!(matches_item(&pred_arr, "cobblestone", 1, &[]));
        assert!(!matches_item(&pred_arr, "dirt", 1, &[]));
    }

    #[test]
    fn matches_inventory_condition_works() {
        let cond = json!({
            "items": [
                {"items": "minecraft:crafting_table"}
            ]
        });
        let inv = [("crafting_table", 1, &[][..])];
        assert!(matches_inventory_condition(&cond, &inv, 0, 35, 1));

        let empty_inv = [];
        assert!(!matches_inventory_condition(&cond, &empty_inv, 0, 36, 0));
    }

    #[test]
    fn matches_location_condition_works() {
        let cond = json!({
            "player": {
                "type": "minecraft:entity_properties",
                "entity": "this",
                "predicate": {
                    "minecraft:location": {
                        "biomes": "minecraft:badlands",
                        "dimension": "minecraft:overworld"
                    }
                }
            }
        });
        assert!(matches_location_condition(
            &cond,
            (0.0, 64.0, 0.0),
            Some("badlands"),
            Some("minecraft:overworld"),
            &[],
            None,
            None,
            None,
            false,
        ));
        assert!(!matches_location_condition(
            &cond,
            (0.0, 64.0, 0.0),
            Some("desert"),
            Some("minecraft:overworld"),
            &[],
            None,
            None,
            None,
            false,
        ));
    }

    #[test]
    fn matches_dimension_condition_works() {
        let cond = json!({
            "to": "minecraft:the_nether"
        });
        assert!(matches_dimension_condition(
            &cond,
            None,
            "minecraft:the_nether"
        ));
        assert!(matches_dimension_condition(&cond, None, "the_nether"));
        assert!(!matches_dimension_condition(
            &cond,
            None,
            "minecraft:the_end"
        ));
    }

    #[test]
    fn matches_damage_condition_works() {
        let cond = json!({
            "damage": {
                "blocked": true,
                "type": {
                    "tags": [
                        {"id": "#minecraft:is_projectile", "expected": true}
                    ]
                }
            }
        });
        assert!(matches_damage_condition(&cond, true, true, None));
        assert!(!matches_damage_condition(&cond, false, true, None));
        assert!(!matches_damage_condition(&cond, true, false, None));
        let ranged = json!({"damage":{"dealt":{"min":2,"max":5}}});
        for (damage, expected) in [
            (Some(1.0), false),
            (Some(2.0), true),
            (Some(5.0), true),
            (Some(6.0), false),
            (None, false),
        ] {
            assert_eq!(
                matches_damage_condition(&ranged, false, false, damage),
                expected
            );
        }
        assert!(matches_damage_condition(&json!({}), false, false, None));
    }

    #[test]
    fn damage_predicate_matches_dealt_and_taken_bounds_independently() {
        let predicate = DamagePredicate::from_value(&json!({
            "dealt": {"min": 2.0, "max": 4.0},
            "taken": {"min": 1.0}
        }));
        for (dealt, taken, expected) in [
            (Some(2.0), Some(1.0), true),
            (Some(4.0), Some(1.0), true),
            (Some(2.5), Some(9.0), true),
            (Some(1.999), Some(1.0), false),
            (Some(4.001), Some(1.0), false),
            (Some(2.5), Some(0.999), false),
            (None, Some(1.0), false),
            (Some(2.5), None, false),
        ] {
            assert_eq!(
                predicate.matches_with_damage(false, false, false, dealt, taken, None,),
                expected,
                "dealt={dealt:?} taken={taken:?}"
            );
        }
        assert!(
            DamagePredicate::default().matches_with_damage(false, false, false, None, None, None)
        );
    }

    #[test]
    fn location_structure_condition_does_not_match_everywhere() {
        for structures in [json!("minecraft:fortress"), json!(["minecraft:fortress"])] {
            let predicate = LocationPredicate::from_value(&json!({
                "player": {
                    "type": "minecraft:entity_properties",
                    "entity": "this",
                    "predicate": { "minecraft:location": { "structures": structures } }
                }
            }));
            assert!(predicate.structure.is_some());
            assert!(!predicate.matches(
                (0.0, 64.0, 0.0),
                Some("plains"),
                Some("minecraft:overworld"),
                None,
                None,
                None,
                None,
                None,
            ));
        }
    }

    #[test]
    fn location_predicate_matches_structures_only_with_structure_context() {
        let predicate = LocationPredicate::from_value(&json!({
            "player": {
                "type": "minecraft:entity_properties",
                "entity": "this",
                "predicate": {
                    "minecraft:location": {
                        "dimension": "minecraft:overworld",
                        "position": {"y": {"min": 64.0, "max": 66.0}},
                        "structures": "minecraft:fortress"
                    }
                }
            }
        }));
        let matches = |position, dimension, structure: Option<&str>| {
            predicate.matches_with_structure(
                position,
                Some("plains"),
                Some(dimension),
                None,
                None,
                None,
                None,
                None,
                |structures| structure.is_some_and(|id| structures.matches_identifier(id)),
            )
        };
        assert!(matches(
            (0.0, 65.0, 0.0),
            "minecraft:overworld",
            Some("minecraft:fortress")
        ));
        assert!(!matches(
            (0.0, 65.0, 0.0),
            "minecraft:overworld",
            Some("minecraft:desert_pyramid")
        ));
        assert!(!matches((0.0, 65.0, 0.0), "minecraft:overworld", None));
        assert!(!matches(
            (0.0, 63.0, 0.0),
            "minecraft:overworld",
            Some("minecraft:fortress")
        ));
        assert!(!matches(
            (0.0, 65.0, 0.0),
            "minecraft:the_nether",
            Some("minecraft:fortress")
        ));
    }

    #[test]
    fn typed_criterion_conditions_parsing() {
        let cond = CriterionConditions::parse(
            "minecraft:inventory_changed",
            r#"{"items":[{"items":"minecraft:diamond","count":{"min":1}}]}"#,
        );
        match &cond {
            CriterionConditions::InventoryChanged(pred) => {
                let inv = [("diamond", 2, &[][..])];
                assert!(pred.matches(&inv, 0, 35, 1));
                let inv_wood = [("oak_planks", 2, &[][..])];
                assert!(!pred.matches(&inv_wood, 0, 35, 1));
            }
            _ => panic!("Expected InventoryChanged variant"),
        }
    }

    #[test]
    fn item_used_on_block_complex_predicate() {
        let cond = CriterionConditions::parse(
            "minecraft:item_used_on_block",
            r#"{
                "location": {
                    "type": "minecraft:all_of",
                    "terms": [
                        {
                            "type": "minecraft:location_check",
                            "predicate": {
                                "block": { "blocks": "minecraft:copper_bulb", "state": { "lit": "true" } }
                            }
                        },
                        {
                            "type": "minecraft:match_tool",
                            "predicate": { "items": "minecraft:redstone_torch" }
                        }
                    ]
                }
            }"#,
        );
        match &cond {
            CriterionConditions::ItemUsedOnBlock(pred) => {
                assert!(pred.matches(
                    "minecraft:copper_bulb",
                    "minecraft:redstone_torch",
                    Some(("lit", "true")),
                    None,
                    None
                ));
                assert!(!pred.matches(
                    "minecraft:copper_bulb",
                    "minecraft:redstone_torch",
                    Some(("lit", "false")),
                    None,
                    None
                ));
                assert!(!pred.matches(
                    "minecraft:tuff",
                    "minecraft:redstone_torch",
                    Some(("lit", "true")),
                    None,
                    None
                ));
            }
            _ => panic!("Expected ItemUsedOnBlock variant"),
        }
    }

    #[test]
    fn walk_on_powder_snow_predicate() {
        let cond = CriterionConditions::parse(
            "minecraft:location",
            r#"{
                "player": {
                    "type": "minecraft:entity_properties",
                    "predicate": {
                        "minecraft:equipment": { "feet": { "items": "minecraft:leather_boots" } },
                        "minecraft:stepping_on": { "block": { "blocks": "minecraft:powder_snow" } }
                    }
                }
            }"#,
        );
        match &cond {
            CriterionConditions::Location(pred) => {
                assert!(pred.matches(
                    (0.0, 64.0, 0.0),
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some("powder_snow"),
                    Some("leather_boots")
                ));
                assert!(!pred.matches(
                    (0.0, 64.0, 0.0),
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some("stone"),
                    Some("leather_boots")
                ));
                assert!(!pred.matches(
                    (0.0, 64.0, 0.0),
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some("powder_snow"),
                    Some("diamond_boots")
                ));
            }
            _ => panic!("Expected Location variant"),
        }
    }

    #[test]
    fn ride_boat_with_goat_predicate() {
        let cond = CriterionConditions::parse(
            "minecraft:started_riding",
            r##"{
                "player": {
                    "type": "minecraft:entity_properties",
                    "predicate": {
                        "vehicle": {
                            "type": "#minecraft:boat",
                            "passenger": { "type": "minecraft:goat" }
                        }
                    }
                }
            }"##,
        );
        match &cond {
            CriterionConditions::StartedRiding(Some(pred)) => {
                assert!(
                    pred.vehicle_type
                        .as_ref()
                        .unwrap()
                        .matches(RegistryKey::EntityType, "minecraft:oak_boat")
                );
                assert!(
                    pred.passenger_type
                        .as_ref()
                        .unwrap()
                        .matches(RegistryKey::EntityType, "minecraft:goat")
                );
                assert!(
                    !pred
                        .passenger_type
                        .as_ref()
                        .unwrap()
                        .matches(RegistryKey::EntityType, "minecraft:pig")
                );
            }
            _ => panic!("Expected StartedRiding variant"),
        }
    }

    #[test]
    fn effects_changed_source_given_as_conditions() {
        let source = |json: &str| match CriterionConditions::parse(
            "minecraft:effects_changed",
            &format!(r#"{{ "source": {json} }}"#),
        ) {
            CriterionConditions::EffectsChanged { source, .. } => source,
            _ => None,
        };
        let condition = r#"{ "condition": "minecraft:entity_properties", "entity": "this",
            "predicate": { "type": "minecraft:dolphin" } }"#;

        let single = source(&format!("[{condition}]")).expect("a source");
        assert!(single.matches("minecraft:dolphin", None, None));
        assert!(!single.matches("minecraft:zombie", None, None));

        let several = source(&format!("[{condition}, {condition}]")).expect("a source");
        assert!(several.matches("minecraft:dolphin", None, None));
        assert!(!several.matches("minecraft:zombie", None, None));
        let adult = r#"{ "condition": "minecraft:entity_properties", "entity": "this",
            "predicate": { "flags": { "is_baby": false } } }"#;
        let adult_dolphin = source(&format!("[{condition}, {adult}]")).expect("a source");
        assert!(adult_dolphin.matches("minecraft:dolphin", None, Some(false)));
        assert!(!adult_dolphin.matches("minecraft:dolphin", None, Some(true)));

        let all_of = source(&format!(
            r#"{{ "type": "minecraft:all_of", "terms": [{condition}] }}"#
        ))
        .expect("a source");
        assert!(all_of.matches("minecraft:dolphin", None, None));
        assert!(!all_of.matches("minecraft:zombie", None, None));

        let all_of = source(&format!(
            r#"{{ "condition": "minecraft:all_of", "terms": [{condition}] }}"#
        ))
        .expect("a source");
        assert!(!all_of.matches("minecraft:zombie", None, None));

        let any_of = source(&format!(
            r#"[{{ "condition": "minecraft:any_of", "terms": [{condition}, {{
                "condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {{ "type": "minecraft:bee" }} }}] }}]"#
        ))
        .expect("a source");
        assert!(any_of.matches("minecraft:dolphin", None, None));
        assert!(any_of.matches("minecraft:bee", None, None));
        assert!(!any_of.matches("minecraft:pufferfish", None, None));
    }

    #[test]
    fn distract_piglin_safe_armor_predicate() {
        let cond = CriterionConditions::parse(
            "minecraft:player_interacted_with_entity",
            r##"{
                "entity": {
                    "predicate": {
                        "type": "minecraft:piglin",
                        "flags": { "is_baby": false }
                    }
                },
                "item": { "items": "minecraft:gold_ingot" },
                "player": {
                    "type": "minecraft:inverted",
                    "term": {
                        "type": "minecraft:any_of",
                        "terms": [
                            {
                                "type": "minecraft:entity_properties",
                                "predicate": {
                                    "equipment": { "head": { "items": "#minecraft:piglin_safe_armor" } }
                                }
                            }
                        ]
                    }
                }
            }"##,
        );
        match &cond {
            CriterionConditions::PlayerInteractedWithEntity {
                entity,
                item,
                player,
            } => {
                assert!(
                    entity
                        .as_ref()
                        .unwrap()
                        .matches("minecraft:piglin", None, Some(false))
                );
                assert!(
                    !entity
                        .as_ref()
                        .unwrap()
                        .matches("minecraft:piglin", None, Some(true))
                );
                assert!(
                    item.as_ref()
                        .unwrap()
                        .matches("minecraft:gold_ingot", 1, &[])
                );
                assert_eq!(player.as_ref().unwrap().safe_armor_disallowed, Some(true));
            }
            _ => panic!("Expected PlayerInteractedWithEntity variant"),
        }

        let cond = CriterionConditions::parse(
            "minecraft:player_interacted_with_entity",
            r##"{
                "player": [
                    { "condition": "minecraft:entity_properties", "entity": "this",
                      "predicate": { "flags": { "is_baby": false } } },
                    { "condition": "minecraft:inverted", "term": {
                        "condition": "minecraft:entity_properties", "entity": "this",
                        "predicate": { "equipment": { "head": { "items": "#minecraft:piglin_safe_armor" } } }
                    } }
                ]
            }"##,
        );
        match &cond {
            CriterionConditions::PlayerInteractedWithEntity { player, .. } => {
                let player = player.as_ref().unwrap();
                assert_eq!(player.safe_armor_disallowed, None);
                assert!(player.disallows_safe_armor());
            }
            _ => panic!("Expected PlayerInteractedWithEntity variant"),
        }
    }
}
