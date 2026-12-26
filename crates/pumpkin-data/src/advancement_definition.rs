use crate::advancement_data::{AdvancementRequirement, FrameType};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::text::TextComponent;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use crate::advancement_condition::CriterionConditions;

pub const VANILLA_ADVANCEMENTS: &[(&str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/advancement_json.rs"));

pub const VANILLA_DEFINITION_RESOURCES: &[(&str, &str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/definition_resources.rs"));

pub const BUILTIN_DEFINITION_REGISTRY_ENTRIES: &[(&str, &str)] = include!(concat!(
    env!("OUT_DIR"),
    "/builtin_definition_registry_entries.rs"
));

pub const VANILLA_DEFINITION_REGISTRY_ENTRIES: &[(&str, &str)] =
    include!(concat!(env!("OUT_DIR"), "/definition_registry_entries.rs"));

const CRITERION_TRIGGERS: &[&str] = include!(concat!(env!("OUT_DIR"), "/advancement_triggers.rs"));

/// Identifies a definition passed through the legacy native advancement API.
pub trait AdvancementReference {
    fn identifier(&self) -> &Identifier;
    fn requirement(&self) -> AdvancementRequirement;
}

impl AdvancementReference for crate::Advancement {
    fn identifier(&self) -> &Identifier {
        &self.id
    }
    fn requirement(&self) -> AdvancementRequirement {
        AdvancementRequirement::from_const(self.requirements)
    }
}

impl AdvancementReference for AdvancementDefinition {
    fn identifier(&self) -> &Identifier {
        &self.id
    }
    fn requirement(&self) -> AdvancementRequirement {
        self.requirements.clone()
    }
}

impl<T: AdvancementReference> AdvancementReference for Arc<T> {
    fn identifier(&self) -> &Identifier {
        self.as_ref().identifier()
    }
    fn requirement(&self) -> AdvancementRequirement {
        self.as_ref().requirement()
    }
}

/// A decoded definition owned by a reloadable advancement snapshot.
#[derive(Clone, Debug)]
pub struct AdvancementDefinition {
    pub id: Identifier,
    pub parent: Option<Identifier>,
    pub display: Option<DisplayInfo>,
    pub rewards: AdvancementRewards,
    pub criteria: BTreeMap<Arc<str>, CriterionDefinition>,
    pub requirements: AdvancementRequirement,
    pub sends_telemetry_event: bool,
    pub position: (f32, f32),
}

impl std::fmt::Display for AdvancementDefinition {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.id.fmt(formatter)
    }
}

#[derive(Clone, Debug)]
pub struct CriterionDefinition {
    pub trigger: Identifier,
    conditions: Value,
    compiled: OnceLock<Arc<CriterionConditions>>,
}

impl CriterionDefinition {
    pub fn conditions(&self) -> &Arc<CriterionConditions> {
        self.compiled.get_or_init(|| {
            Arc::new(CriterionConditions::compile(
                &self.trigger.to_string(),
                &self.conditions,
            ))
        })
    }

    pub const fn source_conditions(&self) -> &Value {
        &self.conditions
    }

    pub fn resolve_conditions(
        &mut self,
        resolve: impl FnOnce(&mut Value) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut conditions = self.conditions.clone();
        resolve(&mut conditions)?;
        self.conditions = conditions;
        self.compiled = OnceLock::new();
        Ok(())
    }
}

impl<'de> Deserialize<'de> for CriterionDefinition {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct RawCriterion {
            trigger: Identifier,
            #[serde(default = "empty_object")]
            conditions: Value,
        }
        let raw = RawCriterion::deserialize(deserializer)?;
        Ok(Self {
            trigger: raw.trigger,
            conditions: raw.conditions,
            compiled: OnceLock::new(),
        })
    }
}

fn empty_object() -> Value {
    Value::Object(Default::default())
}

const fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize)]
pub struct DisplayInfo {
    pub icon: ItemStackTemplate,
    pub title: TextComponent,
    pub description: TextComponent,
    pub background: Option<Identifier>,
    #[serde(default)]
    pub frame: FrameType,
    #[serde(default = "default_true")]
    pub show_toast: bool,
    #[serde(default = "default_true")]
    pub announce_to_chat: bool,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ItemStackTemplate {
    Item(Identifier),
    Stack {
        id: Identifier,
        #[serde(
            default = "default_count",
            deserialize_with = "pumpkin_util::json::deserialize_java_int"
        )]
        count: i32,
        #[serde(default)]
        components: BTreeMap<String, Value>,
    },
}

const fn default_count() -> i32 {
    1
}

impl ItemStackTemplate {
    pub fn to_item_stack(&self) -> Result<crate::item_stack::ItemStack, String> {
        use crate::data_component::DataComponent;
        use crate::data_component_impl::read_data;
        use pumpkin_util::text::hover::ItemComponents;
        let item = crate::item::Item::from_registry_key(&self.item().to_string())
            .ok_or_else(|| format!("Unknown item {}", self.item()))?;
        if item == &crate::item::Item::AIR {
            return Err("Item must not be minecraft:air".to_owned());
        }
        let count = u8::try_from(self.count()).map_err(|error| error.to_string())?;
        let mut stack = crate::item_stack::ItemStack::new(count, item);
        if let Self::Stack { components, .. } = self {
            let value = serde_json::to_value(components).map_err(|error| error.to_string())?;
            let nbt = ItemComponents(value).to_nbt();
            let pumpkin_nbt::tag::NbtTag::Compound(compound) = nbt else {
                return Err("Expected icon component patch".to_owned());
            };
            for (name, value) in components {
                let (removed, id) = name
                    .strip_prefix('!')
                    .map_or((false, name.as_str()), |id| (true, id));
                let id = DataComponent::try_from_name(id)
                    .ok_or_else(|| format!("Unknown icon component {name}"))?;
                let data = if removed {
                    if value.as_object().is_none_or(|value| !value.is_empty()) {
                        return Err(format!(
                            "{name}: expected an empty object for a component removal"
                        ));
                    }
                    None
                } else {
                    let tag = compound
                        .get(name)
                        .ok_or_else(|| format!("Missing icon component {name}"))?;
                    let tag = decode_primitive_component(id, value)?.unwrap_or_else(|| tag.clone());
                    Some(
                        read_data(id, &tag)
                            .ok_or_else(|| format!("Invalid icon component {name}"))?,
                    )
                };
                stack.patch.push((id, data));
            }
        }
        Ok(stack)
    }

    pub fn item(&self) -> &Identifier {
        match self {
            Self::Item(id) | Self::Stack { id, .. } => id,
        }
    }

    pub const fn count(&self) -> i32 {
        match self {
            Self::Item(_) => 1,
            Self::Stack { count, .. } => *count,
        }
    }
}

fn decode_primitive_component(
    id: crate::data_component::DataComponent,
    value: &Value,
) -> Result<Option<pumpkin_nbt::tag::NbtTag>, String> {
    use crate::data_component::DataComponent;
    use pumpkin_nbt::tag::NbtTag;
    let range = match id {
        DataComponent::MaxStackSize => Some((1, 99)),
        DataComponent::MaxDamage => Some((1, i32::MAX)),
        DataComponent::Damage | DataComponent::RepairCost => Some((0, i32::MAX)),
        DataComponent::MapId => Some((i32::MIN, i32::MAX)),
        DataComponent::OminousBottleAmplifier => Some((0, 4)),
        _ => None,
    };
    if let Some((min, max)) = range {
        use serde::de::IntoDeserializer;
        let number = pumpkin_util::json::deserialize_java_int(value.clone().into_deserializer())
            .map_err(|error| error.to_string())?;
        if !(min..=max).contains(&number) {
            return Err(format!("{}: value outside {min}..={max}", id.to_name()));
        }
        return Ok(Some(NbtTag::Int(number)));
    }
    if matches!(
        id,
        DataComponent::MinimumAttackCharge | DataComponent::PotionDurationScale
    ) {
        #[expect(
            clippy::cast_possible_truncation,
            reason = "Codec.FLOAT uses Number.floatValue"
        )]
        let number = value.as_f64().ok_or("Expected a numeric component")? as f32;
        let max = if id == DataComponent::MinimumAttackCharge {
            1.0
        } else {
            f32::INFINITY
        };
        if !(0.0..=max).contains(&number) {
            return Err(format!("{}: value outside range", id.to_name()));
        }
        return Ok(Some(NbtTag::Float(number)));
    }
    Ok(None)
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AdvancementRewards {
    #[serde(default, deserialize_with = "pumpkin_util::json::deserialize_java_int")]
    pub experience: i32,
    #[serde(default)]
    pub loot: LootRewards,
    #[serde(default)]
    pub recipes: Vec<Identifier>,
    pub function: Option<Identifier>,
}

/// Loot rewards use the loot-table registry's holder-set codec in 26.4.
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum LootRewards {
    Reference(String),
    Entries(Vec<Value>),
    Inline(BTreeMap<String, Value>),
}

impl LootRewards {
    fn validate_shape(&self) -> Result<(), String> {
        let reference = |name: &str| {
            Identifier::parse(name)
                .map(|_| ())
                .map_err(|error| error.to_string())
        };
        match self {
            Self::Reference(name) => reference(name.strip_prefix('#').unwrap_or(name)),
            Self::Entries(entries) => {
                for (index, entry) in entries.iter().enumerate() {
                    if let Some(name) = entry.as_str() {
                        reference(name).map_err(|error| format!("[{index}]: {error}"))?;
                    } else if !entry.is_object() {
                        return Err(format!(
                            "[{index}]: expected a loot-table reference or object"
                        ));
                    }
                }
                Ok(())
            }
            Self::Inline(_) => Ok(()),
        }
    }
}

impl Default for LootRewards {
    fn default() -> Self {
        Self::Entries(Vec::new())
    }
}

#[derive(Deserialize)]
struct DefinitionJson {
    parent: Option<Identifier>,
    display: Option<DisplayInfo>,
    #[serde(default)]
    rewards: AdvancementRewards,
    criteria: BTreeMap<Arc<str>, Value>,
    requirements: Option<Vec<Vec<Arc<str>>>>,
    #[serde(default)]
    sends_telemetry_event: bool,
}

fn optional_nulls(value: &mut Value, fields: &[&str]) {
    if let Some(map) = value.as_object_mut() {
        for field in fields {
            if map.get(*field).is_some_and(Value::is_null) {
                map.remove(*field);
            }
        }
    }
}

impl AdvancementDefinition {
    pub fn name(&self) -> TextComponent {
        use pumpkin_util::text::{color::Color, hover::HoverEvent};
        let Some(display) = &self.display else {
            return TextComponent::text(self.id.to_string());
        };
        let color = Color::Named(display.frame.get_color());
        let hover = display
            .title
            .clone()
            .color(color)
            .add_text("\n")
            .add_child(display.description.clone());
        let mut title = display.title.clone();
        title.0.style.hover_event = Some(HoverEvent::show_text(hover));
        title.wrap_in_square_brackets().color(color)
    }

    pub fn decode(id: Identifier, json: &str) -> Result<Self, String> {
        let mut json: Value = serde_json::from_str(json.trim_start_matches('\u{feff}'))
            .map_err(|error| format!("{id}: {error}"))?;
        if !json.is_object() {
            return Err(format!("{id}: expected an advancement object"));
        }
        // JsonOps treats JSON null as absence for optional codec fields.

        optional_nulls(
            &mut json,
            &[
                "parent",
                "display",
                "rewards",
                "requirements",
                "sends_telemetry_event",
            ],
        );
        if let Some(display) = json.get_mut("display") {
            if !display.is_object() {
                return Err(format!("{id}: display: expected an object"));
            }
            optional_nulls(
                display,
                &[
                    "background",
                    "frame",
                    "show_toast",
                    "announce_to_chat",
                    "hidden",
                ],
            );
        }
        if let Some(icon) = json
            .get_mut("display")
            .and_then(|display| display.get_mut("icon"))
        {
            if !icon.is_string() && !icon.is_object() {
                return Err(format!("{id}: display.icon: expected an item template"));
            }
            optional_nulls(icon, &["count", "components"]);
        }
        if let Some(rewards) = json.get_mut("rewards") {
            if !rewards.is_object() {
                return Err(format!("{id}: rewards: expected an object"));
            }
            optional_nulls(rewards, &["experience", "loot", "recipes", "function"]);
        }
        if let Some(criteria) = json.get_mut("criteria").and_then(Value::as_object_mut) {
            for (name, criterion) in criteria {
                if !criterion.is_object() {
                    return Err(format!("{id}: criteria.{name}: expected an object"));
                }
                optional_nulls(criterion, &["conditions"]);
            }
        }
        let raw: DefinitionJson =
            serde_json::from_value(json).map_err(|error| format!("{id}: {error}"))?;
        let criteria = raw
            .criteria
            .into_iter()
            .map(|(name, value)| {
                serde_json::from_value::<CriterionDefinition>(value)
                    .map(|criterion| (name.clone(), criterion))
                    .map_err(|error| format!("{id}: criteria.{name}: {error}"))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        if criteria.is_empty() {
            return Err(format!(
                "{id}: criteria: advancement criteria cannot be empty"
            ));
        }
        if let Some(display) = &raw.display {
            if raw.parent.is_none() && display.background.is_none() {
                return Err(format!(
                    "{id}: display.background: visible advancement roots must have background"
                ));
            }
            if raw.parent.is_some() && display.background.is_some() {
                return Err(format!(
                    "{id}: display.background: only advancement roots can have background"
                ));
            }
            if !(1..=99).contains(&display.icon.count()) {
                return Err(format!("{id}: display.icon.count: expected 1..=99"));
            }
            display
                .icon
                .to_item_stack()
                .map_err(|error| format!("{id}: display.icon: {error}"))?;
        }
        raw.rewards
            .loot
            .validate_shape()
            .map_err(|error| format!("{id}: rewards.loot: {error}"))?;
        let requirements = raw
            .requirements
            .unwrap_or_else(|| criteria.keys().cloned().map(|name| vec![name]).collect());
        let required: BTreeSet<_> = requirements.iter().flatten().collect();
        let criterion_names: BTreeSet<_> = criteria.keys().collect();
        if required != criterion_names {
            return Err(format!(
                "{id}: requirements: criterion names must equal the criteria key set"
            ));
        }
        for (name, criterion) in &criteria {
            if !CRITERION_TRIGGERS.contains(&criterion.trigger.to_string().as_str()) {
                return Err(format!(
                    "{id}: criteria.{name}.trigger: unknown trigger {}",
                    criterion.trigger
                ));
            }
            if !criterion.conditions.is_object() {
                return Err(format!(
                    "{id}: criteria.{name}.conditions: expected an object"
                ));
            }
        }
        Ok(Self {
            id,
            parent: raw.parent,
            display: raw.display,
            rewards: raw.rewards,
            criteria,
            requirements: AdvancementRequirement { requirements },
            sends_telemetry_event: raw.sends_telemetry_event,
            position: (0.0, 0.0),
        })
    }
}

/// Definitions remain available by ID even when their parent graph cannot be resolved.
#[derive(Default)]
pub struct AdvancementDefinitions {
    pub definitions: BTreeMap<Identifier, Arc<AdvancementDefinition>>,
    pub nodes: BTreeMap<Identifier, AdvancementNode>,
    pub roots: Vec<Identifier>,
    pub unresolved: Vec<Identifier>,
}

pub struct AdvancementNode {
    pub parent: Option<Identifier>,
    pub children: Vec<Identifier>,
    pub root: Identifier,
}

impl AdvancementDefinitions {
    pub fn new(definitions: BTreeMap<Identifier, Arc<AdvancementDefinition>>) -> Self {
        let mut result = Self {
            definitions,
            ..Self::default()
        };
        let mut pending: BTreeSet<_> = result.definitions.keys().cloned().collect();
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|id| {
                let parent = result.definitions[id].parent.clone();
                let root = match &parent {
                    Some(parent) => {
                        let Some(node) = result.nodes.get_mut(parent) else {
                            return true;
                        };
                        node.children.push(id.clone());
                        node.root.clone()
                    }
                    None => {
                        result.roots.push(id.clone());
                        id.clone()
                    }
                };
                result.nodes.insert(
                    id.clone(),
                    AdvancementNode {
                        parent,
                        children: Vec::new(),
                        root,
                    },
                );
                false
            });
            if pending.len() == before {
                break;
            }
        }
        result.unresolved = pending.into_iter().collect();
        let ids: Vec<_> = result.nodes.keys().cloned().collect();
        let indices: BTreeMap<_, _> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| (id.clone(), index))
            .collect();
        let mut layout: Vec<_> = ids
            .iter()
            .map(|id| pumpkin_util::advancement_layout::LayoutNode {
                children: result.nodes[id]
                    .children
                    .iter()
                    .map(|id| indices[id])
                    .collect(),
                has_display: result.definitions[id].display.is_some(),
                position: (0.0, 0.0),
            })
            .collect();
        for root in &result.roots {
            if let Some(&index) = indices.get(root)
                && layout[index].has_display
            {
                pumpkin_util::advancement_layout::layout_advancements(&mut layout, index);
            }
        }
        for (id, layout) in ids.into_iter().zip(layout) {
            if let Some(definition) = result.definitions.get_mut(&id) {
                Arc::make_mut(definition).position = layout.position;
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(json: &str) -> Result<AdvancementDefinition, String> {
        AdvancementDefinition::decode(
            Identifier::parse("example:nested/test").map_err(|e| e.to_string())?,
            json,
        )
    }

    #[test]
    fn display_icons_reject_air_like_the_item_codec() {
        for icon in [r#""minecraft:air""#, r#"{"id":"minecraft:air"}"#] {
            let json = format!(
                r#"{{"criteria":{{"a":{{"trigger":"minecraft:impossible"}}}},"display":{{"icon":{icon},"title":"T","description":"D","background":"minecraft:test"}}}}"#
            );
            assert!(decode(&json).is_err());
        }
    }

    #[test]
    fn reward_loot_holder_set_shapes_match_vanilla() -> Result<(), String> {
        for loot in ["{}", "[{}]", "[]", r##""#example:tables""##] {
            let json = format!(
                r#"{{"criteria":{{"a":{{"trigger":"minecraft:impossible"}}}},"rewards":{{"loot":{loot}}}}}"#
            );
            decode(&json)?;
        }
        for loot in ["3", "[3]", r#""Invalid:Name""#, r##"["#example:tables"]"##] {
            let json = format!(
                r#"{{"criteria":{{"a":{{"trigger":"minecraft:impossible"}}}},"rewards":{{"loot":{loot}}}}}"#
            );
            assert!(decode(&json).is_err(), "{json}");
        }
        Ok(())
    }

    #[test]
    fn vanilla_baseline_decodes() -> Result<(), String> {
        let definitions = VANILLA_ADVANCEMENTS
            .iter()
            .map(|(id, json)| {
                let id = Identifier::parse(id).map_err(|e| e.to_string())?;
                let definition = AdvancementDefinition::decode(id.clone(), json)?;
                Ok((id, Arc::new(definition)))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let tree = AdvancementDefinitions::new(definitions);
        assert!(tree.unresolved.is_empty(), "{:?}", tree.unresolved);
        assert_eq!(tree.definitions.len(), VANILLA_ADVANCEMENTS.len());
        Ok(())
    }

    #[test]
    fn requirements_default_and_reject_mismatched_names() -> Result<(), String> {
        let definition =
            decode(r#"{"criteria":{"a":{"trigger":"impossible"},"b":{"trigger":"tick"}}}"#)?;
        assert_eq!(
            definition.requirements.requirements,
            vec![vec![Arc::<str>::from("a")], vec![Arc::<str>::from("b")]]
        );
        for json in [
            "null",
            "[]",
            "{}",
            r#"{"criteria":{}}"#,
            r#"{"criteria":{"a":{"trigger":"impossible"}},"requirements":[["b"]]}"#,
            r#"{"criteria":{"a":{"trigger":"impossible"}},"requirements":[]}"#,
            r#"{"criteria":{"a":{}}}"#,
            r#"{"criteria":{"a":{"trigger":"impossible","conditions":[]}}}"#,
        ] {
            assert!(decode(json).is_err(), "accepted {json}");
        }
        Ok(())
    }

    #[test]
    fn unresolved_parents_and_cycles_remain_in_definition_lookup() -> Result<(), String> {
        let definitions = [
            ("example:root", None),
            ("example:child", Some("example:root")),
            ("other:root", None),
            ("example:orphan", Some("example:missing")),
            ("example:cycle_a", Some("example:cycle_b")),
            ("example:cycle_b", Some("example:cycle_a")),
        ]
        .into_iter()
        .map(|(id, parent)| {
            let id = Identifier::parse(id).map_err(|e| e.to_string())?;
            let mut definition = decode(r#"{"criteria":{"a":{"trigger":"impossible"}}}"#)?;
            definition.id = id.clone();
            definition.parent = parent
                .map(Identifier::parse)
                .transpose()
                .map_err(|e| e.to_string())?;
            Ok((id, Arc::new(definition)))
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
        let tree = AdvancementDefinitions::new(definitions);
        assert_eq!(tree.definitions.len(), 6);
        assert_eq!(tree.nodes.len(), 3);
        assert_eq!(tree.roots.len(), 2);
        assert_eq!(tree.unresolved.len(), 3);
        Ok(())
    }

    #[test]
    fn display_and_rewards_preserve_components_and_defaults() -> Result<(), String> {
        let definition = decode(
            r#"{
            "criteria":{"a":{"trigger":"impossible"}},
            "display":{
                "icon":{"id":"diamond","count":2,"components":{"minecraft:custom_name":{"text":"icon"}}},
                "title":{"translate":"example.title","with":[{"text":"argument"}],"bold":true},
                "description":["description",{"text":" extra","color":"red"}],
                "background":"example:textures/background"
            },
            "rewards":{"experience":7,"loot":["example:loot"],"recipes":["example:recipe"],"function":"example:reward"}
        }"#,
        )?;
        let display = definition.display.ok_or("missing display")?;
        assert_eq!(display.icon.count(), 2);
        assert!(display.show_toast && display.announce_to_chat && !display.hidden);
        assert_eq!(definition.rewards.experience, 7);
        assert_eq!(definition.rewards.recipes[0].to_string(), "example:recipe");
        assert_eq!(
            definition
                .rewards
                .function
                .ok_or("missing function")?
                .to_string(),
            "example:reward"
        );
        let ItemStackTemplate::Stack { components, .. } = display.icon else {
            return Err("lost icon template".to_owned());
        };
        assert_eq!(components["minecraft:custom_name"]["text"], "icon");
        Ok(())
    }

    #[test]
    fn custom_model_data_icon_keeps_numeric_fields() -> Result<(), String> {
        use crate::data_component_impl::CustomModelDataImpl;

        let definition = decode(
            r#"{
            "criteria":{"a":{"trigger":"impossible"}},
            "display":{
                "icon":{"id":"diamond","components":{"minecraft:custom_model_data":{"floats":[1.5],"colors":[1]}}},
                "title":"T","description":"D","background":"minecraft:gui/advancements/backgrounds/stone"
            }
        }"#,
        )?;
        let display = definition.display.ok_or("missing display")?;
        let stack = display.icon.to_item_stack()?;
        let custom = stack
            .get_data_component::<CustomModelDataImpl>()
            .ok_or("missing custom model data")?;
        assert_eq!(custom.floats, vec![1.5]);
        assert_eq!(custom.colors, vec![1]);
        Ok(())
    }

    #[test]
    fn optional_nulls_and_java_integer_conversion_match_vanilla() -> Result<(), String> {
        // Checked with Advancement.CODEC from the official 26.4 server.
        let definition = decode(
            r#"{
            "criteria":{"a":{"trigger":"impossible","conditions":null}},
            "requirements":null,"sends_telemetry_event":null,
            "rewards":{"experience":4294967297},
            "display":{"icon":{"id":"stone","count":1.5,"components":null},
                "title":"T","description":"D","background":"minecraft:foo",
                "show_toast":null,"announce_to_chat":null,"hidden":null,"frame":null}
        }"#,
        )?;
        assert_eq!(definition.rewards.experience, 1);
        let display = definition.display.ok_or("missing display")?;
        assert_eq!(display.icon.count(), 1);
        assert!(display.show_toast && display.announce_to_chat && !display.hidden);
        Ok(())
    }

    #[test]
    fn malformed_display_and_non_object_records_are_rejected() {
        for json in [
            r#"[null,null,{}, {"a":{"trigger":"impossible"}},null,false]"#,
            r#"{"criteria":{"a":["impossible",{}]}}"#,
            r#"{"criteria":{"a":{"trigger":"example:unknown"}}}"#,
            r#"{"criteria":{"a":{"trigger":"impossible"}},"display":{"icon":"stone","title":"T","description":"D"}}"#,
            r#"{"criteria":{"a":{"trigger":"impossible"}},"parent":"example:root","display":{"icon":"stone","title":"T","description":"D","background":"minecraft:foo"}}"#,
            r#"{"criteria":{"a":{"trigger":"impossible"}},"display":{"icon":{"id":"stone","count":0},"title":"T","description":"D","background":"minecraft:foo"}}"#,
        ] {
            assert!(decode(json).is_err(), "accepted {json}");
        }
    }
}
