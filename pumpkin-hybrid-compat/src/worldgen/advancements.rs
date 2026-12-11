use std::collections::{BTreeMap, BTreeSet};

use pumpkin_util::{
    math::bounds::{Bounds, DoubleBounds, IntBounds},
    text::TextComponent,
};
use serde::Deserialize;

use super::tags::valid_resource_id;
use crate::Result;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabricAdvancement {
    pub parent: Option<String>,
    pub criteria: BTreeMap<String, Criterion>,
    pub requirements: Option<Vec<Vec<String>>>,
    pub display: Option<Display>,
    #[serde(default)]
    pub rewards: Rewards,
    #[serde(default)]
    pub sends_telemetry_event: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Display {
    pub title: TextComponent,
    pub description: TextComponent,
    pub icon: Icon,
    #[serde(default)]
    pub frame: Frame,
    pub background: Option<String>,
    #[serde(default = "enabled")]
    pub show_toast: bool,
    #[serde(default = "enabled")]
    pub announce_to_chat: bool,
    #[serde(default)]
    pub hidden: bool,
}

fn enabled() -> bool {
    true
}

/// `ItemStackTemplate`: the item, a count of 1..=99 and its component patch.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Icon {
    pub id: String,
    pub count: Option<i32>,
    pub components: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Frame {
    #[default]
    Task,
    Goal,
    Challenge,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Rewards {
    #[serde(default)]
    pub experience: i32,
    #[serde(default)]
    pub recipes: Vec<String>,
    pub function: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "trigger", deny_unknown_fields)]
pub enum Criterion {
    #[serde(rename = "minecraft:location", alias = "location")]
    Location { conditions: LocationConditions },
    #[serde(rename = "minecraft:changed_dimension", alias = "changed_dimension")]
    ChangedDimension {
        #[serde(default)]
        conditions: DimensionChangeConditions,
    },
    #[serde(rename = "minecraft:player_hurt_entity", alias = "player_hurt_entity")]
    PlayerHurtEntity {
        #[serde(default)]
        conditions: AttackConditions,
    },
    #[serde(
        rename = "minecraft:player_killed_entity",
        alias = "player_killed_entity"
    )]
    PlayerKilledEntity {
        #[serde(default)]
        conditions: KillConditions,
    },
    #[serde(rename = "minecraft:impossible", alias = "impossible")]
    Impossible {},
    #[serde(rename = "minecraft:tick", alias = "tick")]
    Tick {
        #[serde(default)]
        conditions: TickConditions,
    },
    #[serde(rename = "minecraft:inventory_changed", alias = "inventory_changed")]
    InventoryChanged {
        #[serde(default)]
        conditions: InventoryConditions,
    },
    #[serde(rename = "minecraft:slept_in_bed", alias = "slept_in_bed")]
    SleptInBed {
        #[serde(default, rename = "conditions")]
        _conditions: EmptyConditions,
    },
    #[serde(rename = "minecraft:consume_item", alias = "consume_item")]
    ConsumeItem {
        #[serde(default)]
        conditions: ConsumeConditions,
    },
    #[serde(rename = "minecraft:recipe_unlocked", alias = "recipe_unlocked")]
    RecipeUnlocked { conditions: RecipeConditions },
    #[serde(
        rename = "minecraft:player_generates_container_loot",
        alias = "player_generates_container_loot"
    )]
    PlayerGeneratesContainerLoot { conditions: ContainerLootConditions },
    #[serde(
        rename = "minecraft:cured_zombie_villager",
        alias = "cured_zombie_villager"
    )]
    CuredZombieVillager {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:villager_trade", alias = "villager_trade")]
    VillagerTrade {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:item_used_on_block", alias = "item_used_on_block")]
    ItemUsedOnBlock {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:using_item", alias = "using_item")]
    UsingItem {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(
        rename = "minecraft:thrown_item_picked_up_by_entity",
        alias = "thrown_item_picked_up_by_entity"
    )]
    ThrownItemPickedUpByEntity {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:enter_block", alias = "enter_block")]
    EnterBlock {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:entity_hurt_player", alias = "entity_hurt_player")]
    EntityHurtPlayer {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:placed_block", alias = "placed_block")]
    PlacedBlock {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(
        rename = "minecraft:player_interacted_with_entity",
        alias = "player_interacted_with_entity"
    )]
    PlayerInteractedWithEntity {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:any_block_use", alias = "any_block_use")]
    AnyBlockUse {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "minecraft:started_riding", alias = "started_riding")]
    StartedRiding {
        #[serde(default)]
        conditions: RoleConditions,
    },
    #[serde(rename = "pumpkin:code_trigger")]
    CodeTrigger {
        code_trigger: String,
        #[serde(default)]
        conditions: serde_json::Value,
    },
}

impl Criterion {
    /// The trigger's vanilla condition fields, and those of them the engine evaluates.
    #[must_use]
    pub fn role_fields(&self) -> Option<(&'static [&'static str], &'static [&'static str])> {
        Some(match self {
            Self::CuredZombieVillager { .. } => (
                &["player", "villager", "zombie"],
                &["player", "villager", "zombie"],
            ),
            Self::VillagerTrade { .. } => (
                &["player", "villager", "item"],
                &["player", "villager", "item"],
            ),
            Self::ItemUsedOnBlock { .. } => (&["player", "location"], &["player", "location"]),
            Self::UsingItem { .. } => (&["player", "item"], &["player", "item"]),
            Self::ThrownItemPickedUpByEntity { .. } => {
                (&["player", "item", "entity"], &["player", "item", "entity"])
            }
            Self::EnterBlock { .. } => {
                (&["player", "block", "state"], &["player", "block", "state"])
            }
            Self::EntityHurtPlayer { .. } => (&["player", "damage"], &["player", "damage"]),
            Self::InventoryChanged { .. } => (&["player", "slots", "items"], &["player", "items"]),
            _ => return None,
        })
    }
}

/// Trigger conditions by participant role, kept as JSON for the engine: each entity role is a
/// vanilla `ContextAwarePredicate` (loot conditions or a bare entity predicate) and `item` an
/// item predicate.
#[derive(Default, Deserialize)]
#[serde(transparent)]
pub struct RoleConditions(pub BTreeMap<String, serde_json::Value>);

impl RoleConditions {
    /// Whether every vanilla field is one the engine evaluates and parses. Fields vanilla does
    /// not know are ignored, as its codecs ignore them.
    fn valid(&self, vanilla: &[&str], supported: &[&str]) -> bool {
        self.0.iter().all(|(role, predicate)| {
            if !vanilla.contains(&role.as_str()) {
                return true;
            }
            supported.contains(&role.as_str())
                && match role.as_str() {
                    "item" => super::predicates::item_predicate_supported(predicate),
                    "items" => predicate.as_array().is_some_and(|items| {
                        items
                            .iter()
                            .all(super::predicates::item_predicate_supported)
                    }),
                    "block" => predicate.as_str().is_some_and(valid_resource_id),
                    "state" => predicate
                        .as_object()
                        .is_some_and(|state| state.values().all(serde_json::Value::is_string)),
                    "damage" => damage_predicate_supported(predicate),
                    _ => context_predicate_parses(predicate),
                }
        })
    }

    /// The fields vanilla reads, for the engine.
    #[must_use]
    pub fn known(self, vanilla: &[&str]) -> Self {
        Self(
            self.0
                .into_iter()
                .filter(|(role, _)| vanilla.contains(&role.as_str()))
                .collect(),
        )
    }
}

/// A vanilla `DamagePredicate` the engine evaluates.
fn damage_predicate_supported(predicate: &serde_json::Value) -> bool {
    use serde_json::Value;
    predicate.as_object().is_some_and(|fields| {
        fields.iter().all(|(key, value)| match key.as_str() {
            "dealt" | "taken" => matches!(value, Value::Number(_) | Value::Object(_)),
            "blocked" => value.is_boolean(),
            "source_entity" => context_predicate_parses(value),
            "type" => value.is_object(),
            _ => false,
        })
    })
}

fn context_predicate_parses(predicate: &serde_json::Value) -> bool {
    use pumpkin_util::loot_table::parser::parse_condition;
    match predicate {
        serde_json::Value::Array(conditions) => conditions
            .iter()
            .all(|condition| parse_condition(condition).is_some()),
        serde_json::Value::Object(fields)
            if fields.contains_key("type") || fields.contains_key("condition") =>
        {
            parse_condition(predicate).is_some()
        }
        serde_json::Value::Object(_) => parse_condition(&serde_json::json!({
            "type": "minecraft:entity_properties", "entity": "this", "predicate": predicate
        }))
        .is_some(),
        _ => false,
    }
}

#[derive(Default)]
pub struct InventoryConditions {
    pub items: Vec<InventoryItem>,
    pub player: Option<PlayerLocationCheck>,
    /// Item predicates outside the typed contract (exact components, enchantments…), kept as
    /// `player` and `items` role conditions for the engine.
    pub raw: Option<RoleConditions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TypedInventoryConditions {
    #[serde(default)]
    items: Vec<InventoryItem>,
    player: Option<PlayerLocationCheck>,
}

impl<'de> Deserialize<'de> for InventoryConditions {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if let Ok(typed) = serde_json::from_value::<TypedInventoryConditions>(value.clone()) {
            return Ok(Self {
                items: typed.items,
                player: typed.player,
                raw: None,
            });
        }
        let roles: RoleConditions =
            serde_json::from_value(value).map_err(serde::de::Error::custom)?;
        if roles.valid(&["player", "slots", "items"], &["player", "items"]) {
            Ok(Self {
                raw: Some(roles),
                ..Self::default()
            })
        } else {
            Err(serde::de::Error::custom(
                "condición de inventario fuera del contrato",
            ))
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EmptyConditions {}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumeConditions {
    pub item: Option<InventoryItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryItem {
    pub items: Option<ResourceIds>,
    pub tag: Option<String>,
    pub count: Option<Count>,
    #[serde(default)]
    pub predicates: InventoryItemPredicates,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryItemPredicates {
    #[serde(rename = "minecraft:custom_data", alias = "custom_data")]
    pub custom_data: Option<CustomDataPredicate>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum CustomDataPredicate {
    Compound(serde_json::Map<String, serde_json::Value>),
    Snbt(String),
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum Count {
    Exact(u32),
    Range(CountRange),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CountRange {
    pub min: Option<u32>,
    pub max: Option<u32>,
}

impl Count {
    pub fn bounds(&self) -> (Option<u32>, Option<u32>) {
        match self {
            Self::Exact(value) => (Some(*value), Some(*value)),
            Self::Range(range) => (range.min, range.max),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecipeConditions {
    #[serde(alias = "recipe")]
    pub recipes: ResourceIds,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContainerLootConditions {
    pub loot_tables: ResourceIds,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickConditions {
    player: Option<TickPlayer>,
}

impl TickConditions {
    pub fn into_advancements(self) -> Option<BTreeMap<String, AdvancementProgressPredicate>> {
        self.player
            .map(|player| player.predicate.progress.advancements)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TickPlayer {
    #[serde(rename = "type")]
    _kind: EntityPropertiesKind,
    #[serde(rename = "entity")]
    _subject: EntityPropertiesSubject,
    predicate: TickPlayerPredicate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TickPlayerPredicate {
    #[serde(
        rename = "minecraft:type_specific/player",
        alias = "type_specific/player"
    )]
    progress: PlayerProgressPredicate,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlayerProgressPredicate {
    advancements: BTreeMap<String, AdvancementProgressPredicate>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum AdvancementProgressPredicate {
    Complete(bool),
    Criteria(BTreeMap<String, bool>),
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionChangeConditions {
    pub from: Option<String>,
    pub to: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackConditions {
    pub entity: Option<CombatEntity>,
    #[serde(default)]
    pub damage: AttackDamage,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatEntity {
    #[serde(rename = "type")]
    _kind: EntityPropertiesKind,
    #[serde(rename = "entity")]
    _subject: EntityPropertiesSubject,
    predicate: CombatEntityPredicate,
}

impl CombatEntity {
    pub fn into_filters(self) -> (Vec<String>, Option<CombatLocation>) {
        (
            self.predicate
                .entity_type
                .map_or_else(Vec::new, ResourceIds::into_names),
            self.predicate.location,
        )
    }

    fn valid(&self) -> bool {
        match &self.predicate.entity_type {
            None => true,
            Some(ResourceIds::One(id)) => valid_resource_id(id.strip_prefix('#').unwrap_or(id)),
            Some(ResourceIds::Many(ids)) => {
                !ids.is_empty() && ids.iter().all(|id| valid_resource_id(id))
            }
        }
    }
}

#[derive(Deserialize)]
enum EntityPropertiesKind {
    #[serde(rename = "minecraft:entity_properties", alias = "entity_properties")]
    EntityProperties,
}

#[derive(Deserialize)]
enum EntityPropertiesSubject {
    #[serde(rename = "this")]
    This,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CombatEntityPredicate {
    #[serde(rename = "minecraft:entity_type")]
    entity_type: Option<ResourceIds>,
    #[serde(rename = "minecraft:location")]
    location: Option<CombatLocation>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KillConditions {
    pub entity: Option<KillEntity>,
    pub player: Option<KillPlayer>,
}

/// A loot condition the engine's parser understands, kept as JSON for predicates outside the
/// typed contract (such as `minecraft:entity_tags` or player advancements).
#[derive(Clone, Debug)]
pub struct RawCondition(pub serde_json::Value);

impl<'de> Deserialize<'de> for RawCondition {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        pumpkin_util::loot_table::parser::parse_condition(&value)
            .map(|_| Self(value))
            .ok_or_else(|| serde::de::Error::custom("condición fuera del contrato"))
    }
}

/// The killed entity: the typed contract, else a loot condition.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum KillEntity {
    Typed(CombatEntity),
    Raw(RawCondition),
}

/// The killer: a location check, else a loot condition.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum KillPlayer {
    Location(PlayerLocationCheck),
    Raw(RawCondition),
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum PlayerLocationCheck {
    #[serde(rename = "minecraft:location_check", alias = "location_check")]
    LocationCheck { predicate: CombatLocation },
}

impl PlayerLocationCheck {
    pub fn into_location(self) -> CombatLocation {
        let Self::LocationCheck { predicate } = self;
        predicate
    }

    fn valid(&self) -> bool {
        let Self::LocationCheck { predicate } = self;
        predicate.valid()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CombatLocation {
    pub biomes: Option<String>,
    pub dimension: Option<String>,
}

impl CombatLocation {
    fn valid(&self) -> bool {
        self.biomes
            .as_deref()
            .is_none_or(|id| valid_resource_id(id.strip_prefix('#').unwrap_or(id)))
            && self.dimension.as_deref().is_none_or(valid_resource_id)
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttackDamage {
    pub blocked: Option<bool>,
    dealt: Option<Coordinate>,
    taken: Option<Coordinate>,
}

impl AttackDamage {
    pub fn bounds(self) -> [Option<DoubleBounds>; 2] {
        [self.dealt, self.taken]
            .map(|range| range.map(|value| DoubleBounds::from_bounds(value.bounds())))
    }

    fn valid(&self) -> bool {
        [&self.dealt, &self.taken]
            .into_iter()
            .flatten()
            .all(|value| !value.bounds().are_swapped())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub enum ResourceIds {
    One(String),
    Many(Vec<String>),
}

impl ResourceIds {
    pub fn names(&self) -> &[String] {
        match self {
            Self::One(id) => std::slice::from_ref(id),
            Self::Many(ids) => ids,
        }
    }

    pub fn into_names(self) -> Vec<String> {
        match self {
            Self::One(id) => vec![id],
            Self::Many(ids) => ids,
        }
    }
}

impl InventoryItem {
    pub fn resource_names(&self) -> &[String] {
        self.items.as_ref().map_or(&[], ResourceIds::names)
    }

    pub fn item_tag(&self) -> Option<&str> {
        if let [id] = self.resource_names()
            && let Some(tag) = id.strip_prefix('#')
        {
            return Some(tag);
        }
        self.tag.as_deref()
    }

    fn valid(&self) -> bool {
        let ids = self.resource_names();
        if let Some(tag) = self.item_tag() {
            if !valid_resource_id(tag) || (self.tag.is_some() && self.items.is_some()) {
                return false;
            }
        } else if self.items.is_some()
            && (ids.is_empty() || !ids.iter().all(|id| valid_resource_id(id)))
        {
            return false;
        }
        let (min, max) = self.count.as_ref().map_or((None, None), Count::bounds);
        min.zip(max).is_none_or(|(min, max)| min <= max)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationConditions {
    pub player: LocationPlayer,
}

/// The `location` trigger's player: the typed contract, else a vanilla `ContextAwarePredicate`
/// the engine evaluates as loot conditions.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum LocationPlayer {
    Typed(PlayerCondition),
    Raw(RawContextPredicate),
}

/// A `ContextAwarePredicate` the loot parser understands, kept as JSON.
#[derive(Clone, Debug)]
pub struct RawContextPredicate(pub serde_json::Value);

impl<'de> Deserialize<'de> for RawContextPredicate {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        // `location_check` has a strict typed contract; only other predicates fall back here.
        let location_check = value
            .get("type")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|kind| kind.trim_start_matches("minecraft:") == "location_check");
        if !location_check && context_predicate_parses(&value) {
            Ok(Self(value))
        } else {
            Err(serde::de::Error::custom("condición fuera del contrato"))
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum PlayerCondition {
    #[serde(rename = "minecraft:location_check", alias = "location_check")]
    LocationCheck {
        predicate: Location,
        // The location_check codec only evaluates its predicate field.
        #[serde(rename = "minecraft:stepping_on")]
        _stepping_on: Option<serde::de::IgnoredAny>,
    },
    #[serde(rename = "minecraft:entity_properties", alias = "entity_properties")]
    EntityProperties(SteppingPlayer),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SteppingPlayer {
    #[serde(rename = "entity")]
    _subject: EntityPropertiesSubject,
    predicate: SteppingEntityPredicate,
}

impl SteppingPlayer {
    pub fn into_blocks(self) -> Vec<String> {
        self.predicate.stepping_on.block.into_blocks()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SteppingEntityPredicate {
    #[serde(rename = "minecraft:stepping_on", alias = "stepping_on")]
    stepping_on: SteppingLocation,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SteppingLocation {
    block: BlockSelector,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockSelector {
    blocks: ResourceIds,
}

impl BlockSelector {
    pub fn into_blocks(self) -> Vec<String> {
        self.blocks.into_names()
    }

    fn valid(&self) -> bool {
        match &self.blocks {
            ResourceIds::One(id) => valid_resource_id(id.strip_prefix('#').unwrap_or(id)),
            ResourceIds::Many(ids) => ids.iter().all(|id| valid_resource_id(id)),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Location {
    pub biomes: Option<String>,
    pub dimension: Option<String>,
    pub structures: Option<String>,
    pub position: Option<LocationPosition>,
    pub block: Option<BlockSelector>,
    pub light: Option<LightPredicate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightPredicate {
    light: Option<LightLevel>,
}

impl LightPredicate {
    fn range(&self) -> Bounds<i32> {
        let (min, max) = match &self.light {
            None => (None, None),
            Some(LightLevel::Exact(level)) => (Some(*level), Some(*level)),
            Some(LightLevel::Range(range)) => (range.min, range.max),
        };
        Bounds::<i32>::new(min, max)
    }

    pub fn bounds(&self) -> IntBounds {
        IntBounds::from_bounds(self.range())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum LightLevel {
    Exact(i32),
    Range(LightRange),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LightRange {
    min: Option<i32>,
    max: Option<i32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocationPosition {
    x: Option<Coordinate>,
    y: Option<Coordinate>,
    z: Option<Coordinate>,
}

impl LocationPosition {
    pub fn bounds(self) -> [Option<DoubleBounds>; 3] {
        [self.x, self.y, self.z]
            .map(|axis| axis.map(|axis| DoubleBounds::from_bounds(axis.bounds())))
    }

    fn valid(&self) -> bool {
        [&self.x, &self.y, &self.z]
            .into_iter()
            .flatten()
            .all(|axis| !axis.bounds().are_swapped())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Coordinate {
    Exact(f64),
    Range(CoordinateRange),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CoordinateRange {
    min: Option<f64>,
    max: Option<f64>,
}

impl Coordinate {
    fn bounds(&self) -> Bounds<f64> {
        let (min, max) = match self {
            Self::Exact(value) => (Some(*value), Some(*value)),
            Self::Range(range) => (range.min, range.max),
        };
        Bounds::<f64>::new(min, max)
    }
}

impl FabricAdvancement {
    pub(super) fn validate(&self) -> Result<()> {
        if self.criteria.is_empty() || self.criteria.keys().any(String::is_empty) {
            return Err("criteria requiere nombres no vacíos".into());
        }
        if let Some(groups) = &self.requirements {
            let criteria: BTreeSet<_> = self.criteria.keys().collect();
            let required: BTreeSet<_> = groups.iter().flatten().collect();
            if groups.iter().any(Vec::is_empty) || required != criteria {
                return Err("requirements debe incluir todos los criterios declarados".into());
            }
        }
        if self
            .parent
            .as_deref()
            .is_some_and(|id| !valid_resource_id(id))
            || self.rewards.experience < 0
        {
            return Err("parent o rewards.experience inválido".into());
        }
        if self.rewards.recipes.iter().any(|id| !valid_resource_id(id)) {
            return Err("rewards.recipes contiene un identificador inválido".into());
        }
        if self
            .rewards
            .function
            .as_deref()
            .is_some_and(|id| !valid_resource_id(id))
        {
            return Err("rewards.function contiene un identificador inválido".into());
        }
        if let Some(display) = &self.display
            && (!valid_resource_id(&display.icon.id)
                || display
                    .icon
                    .count
                    .is_some_and(|count| !(1..=99).contains(&count))
                || display
                    .background
                    .as_deref()
                    .is_some_and(|id| !valid_resource_id(id)))
        {
            return Err("display contiene un identificador de recurso inválido".into());
        }
        for (name, criterion) in &self.criteria {
            match criterion {
                Criterion::Location { conditions } => {
                    let predicate = match &conditions.player {
                        LocationPlayer::Raw(_) => continue,
                        LocationPlayer::Typed(PlayerCondition::LocationCheck {
                            predicate, ..
                        }) => predicate,
                        LocationPlayer::Typed(PlayerCondition::EntityProperties(player)) => {
                            if !player.predicate.stepping_on.block.valid() {
                                return Err(format!(
                                    "criteria.{name}: selector de bloque inválido"
                                )
                                .into());
                            }
                            continue;
                        }
                    };
                    if predicate.block.as_ref().is_some_and(|block| !block.valid()) {
                        return Err(format!("criteria.{name}: selector de bloque inválido").into());
                    }
                    if predicate
                        .light
                        .as_ref()
                        .is_some_and(|light| light.range().are_swapped())
                    {
                        return Err(format!("criteria.{name}: rango de luz invertido").into());
                    }
                    if predicate.biomes.as_deref().is_some_and(|biome| {
                        !valid_resource_id(biome.strip_prefix('#').unwrap_or(biome))
                    }) || predicate
                        .dimension
                        .as_deref()
                        .is_some_and(|id| !valid_resource_id(id))
                    {
                        return Err(format!("criteria.{name}: bioma o dimensión inválidos").into());
                    }
                    if predicate.structures.as_deref().is_some_and(|structure| {
                        !valid_resource_id(structure.strip_prefix('#').unwrap_or(structure))
                    }) {
                        return Err(format!("criteria.{name}: estructura inválida").into());
                    }
                    if predicate
                        .position
                        .as_ref()
                        .is_some_and(|position| !position.valid())
                    {
                        return Err(format!("criteria.{name}: rango de posición invertido").into());
                    }
                }
                Criterion::InventoryChanged { conditions }
                    if !conditions.items.iter().all(InventoryItem::valid) =>
                {
                    return Err(format!("criteria.{name}: filtro de inventario inválido").into());
                }
                Criterion::InventoryChanged { conditions }
                    if conditions
                        .player
                        .as_ref()
                        .is_some_and(|player| !player.valid()) =>
                {
                    return Err(format!("criteria.{name}: ubicación del jugador inválida").into());
                }
                Criterion::ConsumeItem { conditions }
                    if conditions.item.as_ref().is_some_and(|item| !item.valid()) =>
                {
                    return Err(format!("criteria.{name}: filtro de consumo inválido").into());
                }
                Criterion::ChangedDimension { conditions }
                    if [&conditions.from, &conditions.to]
                        .into_iter()
                        .flatten()
                        .any(|id| !valid_resource_id(id)) =>
                {
                    return Err(
                        format!("criteria.{name}: dimensión de origen o destino inválida").into(),
                    );
                }
                Criterion::PlayerHurtEntity { conditions }
                    if !conditions.damage.valid()
                        || conditions.entity.as_ref().is_some_and(|entity| {
                            !entity.valid() || entity.predicate.location.is_some()
                        }) =>
                {
                    return Err(format!("criteria.{name}: entidad o rango de daño inválido").into());
                }
                Criterion::CuredZombieVillager { conditions }
                    if !conditions.valid(
                        &["player", "villager", "zombie"],
                        &["player", "villager", "zombie"],
                    ) =>
                {
                    return Err(format!(
                        "criteria.{name}: condición de curación fuera del contrato"
                    )
                    .into());
                }
                criterion @ (Criterion::UsingItem { conditions }
                | Criterion::ThrownItemPickedUpByEntity { conditions }
                | Criterion::EnterBlock { conditions }
                | Criterion::EntityHurtPlayer { conditions })
                    if criterion.role_fields().is_some_and(|(vanilla, supported)| {
                        !conditions.valid(vanilla, supported)
                    }) =>
                {
                    return Err(format!("criteria.{name}: condición fuera del contrato").into());
                }
                Criterion::ItemUsedOnBlock { conditions }
                    if !conditions.valid(&["player", "location"], &["player", "location"]) =>
                {
                    return Err(format!(
                        "criteria.{name}: condición de uso en bloque fuera del contrato"
                    )
                    .into());
                }
                Criterion::VillagerTrade { conditions }
                    if !conditions.valid(
                        &["player", "villager", "item"],
                        &["player", "villager", "item"],
                    ) =>
                {
                    return Err(format!(
                        "criteria.{name}: condición de comercio fuera del contrato"
                    )
                    .into());
                }
                Criterion::PlayerKilledEntity { conditions }
                    if conditions
                        .entity
                        .as_ref()
                        .is_some_and(|entity| match entity {
                            KillEntity::Typed(entity) => {
                                !entity.valid()
                                    || entity
                                        .predicate
                                        .location
                                        .as_ref()
                                        .is_some_and(|location| !location.valid())
                            }
                            KillEntity::Raw(_) => false,
                        })
                        || conditions
                            .player
                            .as_ref()
                            .is_some_and(|player| match player {
                                KillPlayer::Location(player) => !player.valid(),
                                KillPlayer::Raw(_) => false,
                            }) =>
                {
                    return Err(format!("criteria.{name}: entidad o ubicación inválida").into());
                }
                Criterion::RecipeUnlocked { conditions }
                    if conditions.recipes.names().is_empty()
                        || !conditions
                            .recipes
                            .names()
                            .iter()
                            .all(|id| valid_resource_id(id)) =>
                {
                    return Err(format!("criteria.{name}: identificador de receta inválido").into());
                }
                Criterion::PlayerGeneratesContainerLoot { conditions }
                    if conditions.loot_tables.names().is_empty()
                        || !conditions
                            .loot_tables
                            .names()
                            .iter()
                            .all(|id| valid_resource_id(id)) =>
                {
                    return Err(format!(
                        "criteria.{name}: identificador de tabla de botín inválido"
                    )
                    .into());
                }
                Criterion::Tick { conditions }
                    if conditions.player.as_ref().is_some_and(|player| {
                        player
                            .predicate
                            .progress
                            .advancements
                            .keys()
                            .any(|id| !valid_resource_id(id))
                    }) =>
                {
                    return Err(format!("criteria.{name}: identificador de avance inválido").into());
                }
                Criterion::CodeTrigger { code_trigger, .. }
                    if !valid_resource_id(code_trigger) =>
                {
                    return Err(
                        format!("criteria.{name}: identificador de trigger inválido").into(),
                    );
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_container_loot_advancement() {
        let fixture = r#"{"criteria":{"open":{"trigger":"minecraft:player_generates_container_loot",
          "conditions":{"loot_tables":"backrooms:chest/cannibal_vending_machine"}}}}"#;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();

        let invalid = fixture.replace(
            "backrooms:chest/cannibal_vending_machine",
            "backrooms:../escape",
        );
        let advancement: FabricAdvancement = serde_json::from_str(&invalid).unwrap();
        assert!(
            advancement
                .validate()
                .unwrap_err()
                .to_string()
                .contains("criteria.open")
        );
    }

    #[test]
    fn validates_kill_criteria_with_victim_and_player_locations() {
        let fixture = r##"{"criteria":{"kill":{"trigger":"minecraft:player_killed_entity",
          "conditions":{"entity":{"entity":"this","type":"minecraft:entity_properties",
            "predicate":{"minecraft:entity_type":"minecraft:cave_spider",
              "minecraft:location":{"biomes":"#backrooms:backrooms"}}},
            "player":{"type":"minecraft:location_check","predicate":{"dimension":"example:level"}}}}}}"##;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();
        let invalid = fixture.replace("#backrooms:backrooms", "#backrooms:Invalid");
        let advancement: FabricAdvancement = serde_json::from_str(&invalid).unwrap();
        assert!(
            advancement
                .validate()
                .unwrap_err()
                .to_string()
                .contains("criteria.kill")
        );
    }

    #[test]
    fn keeps_kill_predicates_outside_the_typed_contract_as_loot_conditions() {
        let fixture = r##"{"criteria":{"kill":{"trigger":"minecraft:player_killed_entity",
          "conditions":{"entity":{"entity":"this","type":"minecraft:entity_properties",
            "predicate":{"minecraft:entity_type":"minecraft:evoker",
              "minecraft:entity_tags":{"any_of":["dnt_barrack_captain"]}}},
            "player":{"type":"minecraft:entity_properties","entity":"this",
              "predicate":{"minecraft:type_specific/player":
                {"advancements":{"example:first":true}}}}}}}}"##;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();
        let Some(Criterion::PlayerKilledEntity { conditions }) =
            advancement.criteria.into_values().next()
        else {
            panic!("kill criterion expected");
        };
        assert!(matches!(conditions.entity, Some(KillEntity::Raw(_))));
        assert!(matches!(conditions.player, Some(KillPlayer::Raw(_))));
        // A condition the loot parser rejects is outside the contract.
        let broken = r#"{"criteria":{"kill":{"trigger":"minecraft:player_killed_entity",
          "conditions":{"player":{"type":"minecraft:no_such_condition"}}}}}"#;
        assert!(serde_json::from_str::<FabricAdvancement>(broken).is_err());
    }

    #[test]
    fn keeps_role_conditions_of_cure_trade_and_location_triggers() {
        let fixture = r##"{"criteria":{
          "cure":{"trigger":"minecraft:cured_zombie_villager","conditions":{"villager":{
            "type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:location":{"structures":"example:residence"}}}}},
          "trade":{"trigger":"minecraft:villager_trade","conditions":{
            "villager":{"minecraft:entity_tags":{"any_of":["quest"]}},
            "item":{"items":"minecraft:map"}}},
          "enter":{"trigger":"minecraft:location","conditions":{"player":{
            "type":"minecraft:entity_properties","entity":"this",
            "predicate":{"minecraft:location":{"structures":"#example:taverns"}}}}}}}"##;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();
        assert!(matches!(
            advancement.criteria["enter"],
            Criterion::Location {
                conditions: LocationConditions {
                    player: LocationPlayer::Raw(_)
                }
            }
        ));
        // Vanilla ignores fields a trigger does not know; a vanilla field the engine cannot
        // evaluate is refused.
        let unknown = fixture.replace(
            "\"villager\":{\n            \"type\"",
            "\"zombie_horse\":{\n            \"type\"",
        );
        let advancement: FabricAdvancement = serde_json::from_str(&unknown).unwrap();
        advancement.validate().unwrap();
        let slots = r#"{"criteria":{"slots":{"trigger":"minecraft:inventory_changed","conditions":{
          "slots":{"empty":1},"items":[{"components":{"minecraft:custom_name":"A"}}]}}}}"#;
        assert!(serde_json::from_str::<FabricAdvancement>(slots).is_err());
    }

    #[test]
    fn keeps_item_location_and_exact_inventory_predicates_as_role_conditions() {
        let fixture = r##"{"criteria":{
          "unlock":{"trigger":"minecraft:item_used_on_block","conditions":{"location":{
            "type":"minecraft:all_of","terms":[
              {"type":"minecraft:location_check","predicate":{"block":{"blocks":"minecraft:vault"}}},
              {"type":"minecraft:match_tool","predicate":{"items":"minecraft:ominous_trial_key"}}]}}},
          "chart":{"trigger":"minecraft:inventory_changed","conditions":{"items":[
            {"components":{"minecraft:custom_model_data":{"strings":["dnt:chart"]}},
             "predicates":{"minecraft:custom_data":{"dnt_chart_bundle":false}}}]}}}}"##;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();
        let Criterion::InventoryChanged { conditions } = &advancement.criteria["chart"] else {
            panic!("inventory criterion expected");
        };
        assert!(conditions.raw.is_some() && conditions.items.is_empty());
    }

    #[test]
    fn validates_player_hurt_entity_criteria() {
        let fixture = r#"{"criteria":{"hit":{"trigger":"minecraft:player_hurt_entity",
          "conditions":{"entity":{"entity":"this","type":"minecraft:entity_properties",
            "predicate":{"minecraft:entity_type":"backrooms:empress_deathmoth"}},
            "damage":{"blocked":false,"dealt":{"min":2.5},"taken":3}}}}}"#;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();
        let invalid_type = fixture.replace("backrooms:empress_deathmoth", "backrooms:Invalid");
        let invalid_range = fixture.replace(r#"{"min":2.5}"#, r#"{"min":2.5,"max":2}"#);
        for invalid in [invalid_type, invalid_range] {
            let advancement: FabricAdvancement = serde_json::from_str(&invalid).unwrap();
            assert!(
                advancement
                    .validate()
                    .unwrap_err()
                    .to_string()
                    .contains("criteria.hit")
            );
        }
        let wrong_subject = fixture.replace(r#""entity":"this""#, r#""entity":"attacker""#);
        assert!(serde_json::from_str::<FabricAdvancement>(&wrong_subject).is_err());
    }

    #[test]
    fn validates_dimension_change_criteria() {
        for criterion in [
            r#"{"trigger":"minecraft:changed_dimension"}"#,
            r#"{"trigger":"minecraft:changed_dimension","conditions":{"to":"backrooms:level_0.9"}}"#,
            r#"{"trigger":"minecraft:changed_dimension","conditions":{"from":"overworld","to":"example:rooms/entry"}}"#,
        ] {
            let json = format!(r#"{{"criteria":{{"enter":{criterion}}}}}"#);
            let advancement: FabricAdvancement = serde_json::from_str(&json).unwrap();
            advancement.validate().unwrap();
        }
        let invalid = r#"{"criteria":{"enter":{"trigger":"minecraft:changed_dimension","conditions":{"from":"example:../escape"}}}}"#;
        let advancement: FabricAdvancement = serde_json::from_str(invalid).unwrap();
        assert!(
            advancement
                .validate()
                .unwrap_err()
                .to_string()
                .contains("criteria.enter")
        );
    }

    #[test]
    fn validates_advancement_reward_function_ids() {
        let json = r#"{"criteria":{"map":{"trigger":"minecraft:impossible"}},
            "rewards":{"experience":3,"function":"example:rewards/map"}}"#;
        let advancement: FabricAdvancement = serde_json::from_str(json).unwrap();
        advancement.validate().unwrap();

        for id in ["rewards/map", "#example:rewards/map", "example:Bad"] {
            let replaced = json.replace("example:rewards/map", id);
            let advancement: FabricAdvancement = serde_json::from_str(&replaced).unwrap();
            assert_eq!(advancement.validate().is_ok(), id == "rewards/map");
        }
    }

    #[test]
    fn parses_custom_data_inventory_predicates() {
        let json = r#"{"criteria":{"map":{"trigger":"minecraft:inventory_changed",
            "conditions":{"items":[{"items":"minecraft:filled_map",
                "predicates":{"minecraft:custom_data":{"colony_map":true}}}]}}}}"#;
        let advancement: FabricAdvancement = serde_json::from_str(json).unwrap();
        advancement.validate().unwrap();

        let unknown = json.replace("minecraft:custom_data", "minecraft:unknown");
        assert!(serde_json::from_str::<FabricAdvancement>(&unknown).is_err());
        let invalid = json.replace(r#"{"colony_map":true}"#, "true");
        assert!(serde_json::from_str::<FabricAdvancement>(&invalid).is_err());
    }

    #[test]
    fn accepts_stepping_on_next_to_a_location_check_predicate() {
        let fixture = r#"{
            "criteria": {"location": {"trigger": "minecraft:location", "conditions": {
                "player": {"type": "minecraft:location_check",
                    "predicate": {"position": {"y": 21}},
                    "minecraft:stepping_on": {"block": {"blocks": "minecraft:diamond_block"}}
                }
            }}}
        }"#;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();

        let filter = fixture.replace(
            r#"{"position": {"y": 21}}"#,
            r#"{"position": {"y": 21}, "minecraft:stepping_on": {}}"#,
        );
        assert!(serde_json::from_str::<FabricAdvancement>(&filter).is_err());
    }

    #[test]
    fn validates_block_selectors_for_supporting_block_advancements() {
        let fixture = r#"{
            "criteria": {"grounded": {"trigger":"minecraft:location","conditions":{
                "player":{"type":"minecraft:entity_properties","entity":"this","predicate":{
                    "minecraft:stepping_on":{"block":{"blocks":"example:stone"}}
                }}
            }}}
        }"#;
        for (selector, valid) in [
            (r#""example:stone""#, true),
            (r##""#example:floor""##, true),
            (r#"["example:stone","minecraft:glass"]"#, true),
            (r#"[]"#, true),
            (r#"["example:Invalid"]"#, false),
        ] {
            let input = fixture.replace(r#""example:stone""#, selector);
            let advancement: FabricAdvancement = serde_json::from_str(&input).unwrap();
            assert_eq!(advancement.validate().is_ok(), valid, "{selector}");
        }
    }

    #[test]
    fn location_check_validates_block_and_light_filters() {
        let fixture = r##"{
            "criteria": {"phase": {"trigger":"minecraft:location","conditions":{
                "player":{"type":"minecraft:location_check","predicate":{
                    "biomes":"example:sewers",
                    "block":{"blocks":"#example:sludge"},
                    "light":{"light":{"min":0,"max":3}}
                }}
            }}}
        }"##;
        let parsed: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        parsed.validate().unwrap();
        for (source, replacement) in [
            ("#example:sludge", "#example:Invalid"),
            (r#""max":3"#, r#""max":-1"#),
        ] {
            let parsed: FabricAdvancement =
                serde_json::from_str(&fixture.replace(source, replacement)).unwrap();
            assert!(parsed.validate().is_err());
        }
    }

    #[test]
    fn validates_exact_and_ranged_advancement_coordinates() {
        let fixture = r#"{
            "criteria": {"inside": {"trigger": "minecraft:location", "conditions": {
                "player": {"type": "minecraft:location_check", "predicate": {
                    "position": {"x": 3.5, "y": {"min": 21}, "z": {"max": -2.5}}
                }}
            }}}
        }"#;
        let advancement: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        advancement.validate().unwrap();

        let reversed = fixture.replace(r#"{"min": 21}"#, r#"{"min": 21, "max": 20}"#);
        let advancement: FabricAdvancement = serde_json::from_str(&reversed).unwrap();
        assert!(
            advancement
                .validate()
                .unwrap_err()
                .to_string()
                .contains("criteria.inside")
        );

        let unknown_axis = fixture.replace(r#""x": 3.5"#, r#""w": 3.5"#);
        assert!(serde_json::from_str::<FabricAdvancement>(&unknown_axis).is_err());
    }

    #[test]
    fn validates_structure_location_criteria() {
        let fixture = r#"{
            "criteria": {"inside": {"trigger": "minecraft:location", "conditions": {
                "player": {"type": "minecraft:location_check", "predicate": {
                    "dimension": "example:world", "structures": "example:hall"
                }}
            }}}
        }"#;
        let valid: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        valid.validate().unwrap();

        for selector in ["#minecraft:village", "example:Invalid", "#"] {
            let replaced = fixture.replace("example:hall", selector);
            let advancement: FabricAdvancement = serde_json::from_str(&replaced).unwrap();
            assert_eq!(
                advancement.validate().is_ok(),
                selector == "#minecraft:village"
            );
        }
    }

    #[test]
    fn validates_tick_advancement_progress_predicates() {
        let fixture = r#"{
            "criteria": {"window": {"trigger":"minecraft:tick","conditions":{
                "player":{"type":"minecraft:entity_properties","entity":"this","predicate":{
                    "minecraft:type_specific/player":{"advancements":{
                        "example:occupied_window":true,
                        "example:vacant_window":{"seen":true,"opened":false}
                    }}
                }}
            }}}
        }"#;
        let parsed: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        parsed.validate().unwrap();

        let bad_id = fixture.replace("example:occupied_window", "example:Invalid");
        let invalid: FabricAdvancement = serde_json::from_str(&bad_id).unwrap();
        assert!(invalid.validate().is_err());
        assert!(
            serde_json::from_str::<FabricAdvancement>(&fixture.replace(
                r#""example:occupied_window":true"#,
                r#""example:occupied_window":"true""#
            ))
            .is_err()
        );
    }

    #[test]
    fn accepts_styled_display_components_and_unconditional_ticks() {
        let input = r#"{
            "display": {
                "icon": {"id": "minecraft:campfire"},
                "title": {"text": "Campfire cooking", "color": "green", "font": "minecraft:default"},
                "description": {"translate": "recipe.example", "with": ["campfire"]}
            },
            "criteria": {"installed": {"trigger": "minecraft:tick"}}
        }"#;
        let parsed: FabricAdvancement = serde_json::from_str(input).unwrap();
        parsed.validate().unwrap();
        let display = parsed.display.unwrap();
        let title = display.title.0.to_nbt_compound();
        assert_eq!(title.get_string("text"), Some("Campfire cooking"));
        assert_eq!(title.get_string("color"), Some("green"));
        assert_eq!(title.get_string("font"), Some("minecraft:default"));
        let description = display.description.0.to_nbt_compound();
        assert_eq!(description.get_string("translate"), Some("recipe.example"));
        assert_eq!(description.get_list("with").unwrap().len(), 1);

        let filtered_tick = input.replace(
            r#""trigger": "minecraft:tick""#,
            r#""trigger": "minecraft:tick", "conditions": {"player": {}}"#,
        );
        assert!(serde_json::from_str::<FabricAdvancement>(&filtered_tick).is_err());
    }

    #[test]
    fn accepts_sleep_and_consumption_criteria() {
        let json = r##"{"criteria":{
            "bed":{"trigger":"minecraft:slept_in_bed"},
            "any":{"trigger":"minecraft:consume_item"},
            "drink":{"trigger":"minecraft:consume_item","conditions":{"item":{
                "items":"#example:drinks","count":{"min":2},
                "predicates":{"minecraft:custom_data":{"origin":"example"}}
            }}}
        }}"##;
        let advancement: FabricAdvancement = serde_json::from_str(json).unwrap();
        advancement.validate().unwrap();
        for (valid, invalid) in [
            ("#example:drinks", "#example:Invalid"),
            (r#"{"min":2}"#, r#"{"min":2,"max":1}"#),
        ] {
            let parsed: FabricAdvancement =
                serde_json::from_str(&json.replace(valid, invalid)).unwrap();
            assert!(parsed.validate().is_err());
        }
    }

    #[test]
    fn accepts_inventory_changes_without_item_filters() {
        for conditions in [
            "",
            r#","conditions":{}"#,
            r#","conditions":{"items":[]}"#,
            r##","conditions":{"player":{"type":"minecraft:location_check",
               "predicate":{"biomes":"#example:rooms"}}}"##,
        ] {
            let input = format!(
                r#"{{"criteria":{{"event":{{"trigger":"minecraft:inventory_changed"{conditions}}}}}}}"#
            );
            let advancement: FabricAdvancement = serde_json::from_str(&input).unwrap();
            advancement.validate().unwrap();
            let Criterion::InventoryChanged { conditions } = &advancement.criteria["event"] else {
                panic!("expected an inventory criterion");
            };
            assert!(conditions.items.is_empty());
        }
    }

    #[test]
    fn validates_inventory_advancement_player_location() {
        let fixture = r##"{
            "criteria": {"furnace": {"trigger":"minecraft:inventory_changed","conditions":{
                "player":{"type":"minecraft:location_check","predicate":{
                    "biomes":"#example:rooms","dimension":"example:floor_1"
                }},
                "items":[{"items":"minecraft:furnace"}]
            }}}
        }"##;
        let parsed: FabricAdvancement = serde_json::from_str(fixture).unwrap();
        parsed.validate().unwrap();

        for (source, replacement) in [
            ("#example:rooms", "#example:Invalid"),
            ("example:floor_1", "#example:floor_1"),
        ] {
            let invalid: FabricAdvancement =
                serde_json::from_str(&fixture.replace(source, replacement)).unwrap();
            assert!(invalid.validate().is_err());
        }
    }

    #[test]
    fn parses_inventory_and_recipe_unlock_criteria_with_recipe_rewards() {
        let input = r##"{
            "parent": "minecraft:recipes/root",
            "criteria": {
                "has_item": {"trigger":"minecraft:inventory_changed",
                    "conditions":{"items":[{"items":"#minecraft:planks","count":{"min":2}}]}},
                "has_recipe": {"trigger":"minecraft:recipe_unlocked",
                    "conditions":{"recipes":["example:alternate","example:bonus"]}}
            },
            "requirements": [["has_item","has_recipe"]],
            "rewards": {"recipes":["example:bonus"]}
        }"##;
        let parsed = serde_json::from_str::<FabricAdvancement>(input).unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.rewards.recipes, ["example:bonus"]);
        for invalid in [
            input.replace("example:bonus", "bad:Invalid"),
            input.replace(r#"{"min":2}"#, r#"{"min":2,"max":1}"#),
            input.replace(r#"["example:alternate","example:bonus"]"#, "[]"),
        ] {
            let parsed: FabricAdvancement = serde_json::from_str(&invalid).unwrap();
            assert!(parsed.validate().is_err(), "{invalid}");
        }
    }
}
