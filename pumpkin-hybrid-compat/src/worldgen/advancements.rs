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

/// `display.icon`, vanilla `ItemStackTemplate.CODEC`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Icon {
    pub id: String,
    #[serde(default = "one_item")]
    pub count: u8,
    /// Data components of the icon, checked by the host against Pumpkin's component codecs.
    #[serde(default)]
    pub components: Option<serde_json::Map<String, serde_json::Value>>,
}

const fn one_item() -> u8 {
    1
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
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InventoryConditions {
    #[serde(default)]
    pub items: Vec<InventoryItem>,
    pub player: Option<PlayerLocationCheck>,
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
    pub entity: Option<CombatEntity>,
    pub player: Option<PlayerLocationCheck>,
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
        if let [id] = self.resource_names() {
            if let Some(tag) = id.strip_prefix('#') {
                return Some(tag);
            }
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
    pub player: PlayerCondition,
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
                        PlayerCondition::LocationCheck { predicate, .. } => predicate,
                        PlayerCondition::EntityProperties(player) => {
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
                Criterion::PlayerKilledEntity { conditions }
                    if conditions.entity.as_ref().is_some_and(|entity| {
                        !entity.valid()
                            || entity
                                .predicate
                                .location
                                .as_ref()
                                .is_some_and(|location| !location.valid())
                    }) || conditions
                        .player
                        .as_ref()
                        .is_some_and(|player| !player.valid()) =>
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
