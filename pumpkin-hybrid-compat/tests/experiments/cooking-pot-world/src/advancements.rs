use std::{collections::BTreeMap, path::PathBuf};

use pumpkin_command::{snbt::SnbtParser, string_reader::StringReader};
use pumpkin_data::{
    Advancement, Block,
    advancement_data::{
        AdvancementCondition, AdvancementCriterion, AdvancementDisplay, AdvancementProgressCheck,
        AdvancementReward, AttackCondition, CombatLocationCondition, FrameType,
        InventoryChangedCondition, ItemCondition, KillCondition, LocationCondition,
        LocationFilters, install_advancements,
    },
    item_stack::ItemStack,
    structures::StructureKeys,
    tag::{RegistryKey, get_tag_values},
};
use pumpkin_hybrid_compat::{
    Result,
    worldgen::{
        AdvancementCriterion as FabricCriterion, AdvancementFrame, AdvancementItemPredicate,
        AdvancementPlayerCondition, AdvancementProgressPredicate, CombatLocation,
        CustomDataPredicate, FabricAdvancement,
    },
};
use pumpkin_nbt::{NbtCompound, tag::NbtTag};
use pumpkin_util::identifier::Identifier;
use serde_json::{Number, Value};

pub(super) fn install(jars: Vec<(PathBuf, BTreeMap<String, FabricAdvancement>)>) -> Result<()> {
    let mut additions = BTreeMap::new();
    let mut reward_functions = BTreeMap::new();
    for (jar, definitions) in jars {
        for (name, definition) in definitions {
            let id = Identifier::parse(&name)?;
            if let Some(function) = &definition.rewards.function {
                reward_functions.insert(id.clone(), Identifier::parse(function)?.to_string());
            }
            let advancement = lower(id.clone(), definition)
                .map_err(|error| format!("{}: advancement {name}: {error}", jar.display()))?;
            if additions.insert(id, advancement).is_some() {
                return Err(format!("{}: advancement {name} duplicado", jar.display()).into());
            }
        }
    }
    let count = additions.len();
    install_advancements(additions, reward_functions)?;
    if count > 0 {
        println!("Avances Fabric: {count}");
    }
    Ok(())
}

fn lower(id: Identifier, definition: FabricAdvancement) -> Result<Advancement> {
    let parent = definition
        .parent
        .as_deref()
        .map(Identifier::parse)
        .transpose()?;
    let display = definition
        .display
        .map(|display| -> Result<&'static AdvancementDisplay> {
            let mut icon = serde_json::Map::new();
            icon.insert("id".into(), Value::String(display.icon.id.clone()));
            if let Some(count) = display.icon.count {
                icon.insert("count".into(), Value::from(count));
            }
            if let Some(components) = &display.icon.components {
                icon.insert("components".into(), Value::Object(components.clone()));
            }
            let icon = json_nbt(Value::Object(icon))
                .as_ref()
                .and_then(|tag| {
                    ItemStack::read_item_stack_template(tag).or_else(|| match tag {
                        NbtTag::Compound(compound) => ItemStack::read_item_stack_partial(compound)
                            .filter(|stack| !stack.is_empty() && stack.item_count <= 99),
                        _ => None,
                    })
                })
                .ok_or_else(|| format!("display.icon inválido {}", display.icon.id))?;
            Ok(Box::leak(Box::new(
                AdvancementDisplay::new(
                    "",
                    "",
                    icon,
                    match display.frame {
                        AdvancementFrame::Task => FrameType::Task,
                        AdvancementFrame::Goal => FrameType::Goal,
                        AdvancementFrame::Challenge => FrameType::Challenge,
                    },
                    display.background.map(|background| &*background.leak()),
                    display.show_toast,
                    display.hidden,
                    display.announce_to_chat,
                    0.0,
                    0.0,
                )
                .with_text_components(display.title, display.description),
            )))
        })
        .transpose()?;
    let mut criteria = Vec::with_capacity(definition.criteria.len());
    for (name, criterion) in definition.criteria {
        let (trigger, conditions) = match criterion {
            FabricCriterion::Impossible {}
            | FabricCriterion::PlacedBlock { .. }
            | FabricCriterion::PlayerInteractedWithEntity { .. }
            | FabricCriterion::AnyBlockUse { .. }
            | FabricCriterion::StartedRiding { .. }
            | FabricCriterion::CodeTrigger { .. } => {
                ("minecraft:impossible", AdvancementCondition::Empty)
            }
            FabricCriterion::Tick { conditions } => {
                let condition = match conditions.into_advancements() {
                    Some(advancements) => {
                        let checks = advancements
                            .into_iter()
                            .map(|(id, requirement)| {
                                let check = match requirement {
                                    AdvancementProgressPredicate::Complete(value) => {
                                        AdvancementProgressCheck::Complete(value)
                                    }
                                    AdvancementProgressPredicate::Criteria(criteria) => {
                                        AdvancementProgressCheck::Criteria(
                                            criteria
                                                .into_iter()
                                                .map(|(name, done)| (&*name.leak(), done))
                                                .collect::<Vec<_>>()
                                                .leak(),
                                        )
                                    }
                                };
                                Ok((Identifier::parse(&id)?, check))
                            })
                            .collect::<Result<Vec<_>>>()?;
                        AdvancementCondition::TickWithAdvancementProgress(checks.leak())
                    }
                    None => AdvancementCondition::Tick,
                };
                ("minecraft:tick", condition)
            }
            FabricCriterion::ChangedDimension { conditions } => (
                "minecraft:changed_dimension",
                AdvancementCondition::ChangedDimension {
                    from: conditions.from.map(|id| &*id.leak()),
                    to: conditions.to.map(|id| &*id.leak()),
                },
            ),
            FabricCriterion::PlayerHurtEntity { conditions } => {
                let blocked = conditions.damage.blocked;
                let [dealt, taken] = conditions.damage.bounds();
                let (types, _) = conditions
                    .entity
                    .map(|entity| entity.into_filters())
                    .unwrap_or_default();
                (
                    "minecraft:player_hurt_entity",
                    AdvancementCondition::PlayerHurtEntityFiltered(Box::leak(Box::new(
                        AttackCondition {
                            entity_types: leak_resource_ids(types),
                            blocked,
                            dealt,
                            taken,
                        },
                    ))),
                )
            }
            FabricCriterion::PlayerKilledEntity { conditions } => {
                use pumpkin_hybrid_compat::worldgen::{
                    AdvancementKillEntity as KillEntity, AdvancementKillPlayer as KillPlayer,
                };
                let leak = |value: serde_json::Value| -> &'static str { value.to_string().leak() };
                let (types, victim, victim_condition) = match conditions.entity {
                    Some(KillEntity::Typed(entity)) => {
                        let (types, victim) = entity.into_filters();
                        (types, victim, None)
                    }
                    Some(KillEntity::Raw(condition)) => (Vec::new(), None, Some(leak(condition.0))),
                    None => (Vec::new(), None, None),
                };
                let (player, player_condition) = match conditions.player {
                    Some(KillPlayer::Location(player)) => (Some(player.into_location()), None),
                    Some(KillPlayer::Raw(condition)) => (None, Some(leak(condition.0))),
                    None => (None, None),
                };
                (
                    "minecraft:player_killed_entity",
                    AdvancementCondition::PlayerKilledEntityFiltered(Box::leak(Box::new(
                        KillCondition {
                            entity_types: leak_resource_ids(types),
                            victim: combat_location(victim),
                            player: combat_location(player),
                            victim_condition,
                            player_condition,
                        },
                    ))),
                )
            }
            FabricCriterion::InventoryChanged {
                conditions:
                    pumpkin_hybrid_compat::worldgen::AdvancementInventoryConditions {
                        raw: Some(roles),
                        ..
                    },
            } => (
                "minecraft:inventory_changed",
                role_condition(roles.known(&["player", "slots", "items"])),
            ),
            FabricCriterion::InventoryChanged { conditions } => {
                let player_location = conditions
                    .player
                    .map(|player| combat_location(Some(player.into_location())));
                let (items, custom_data): (Vec<_>, Vec<_>) = conditions
                    .items
                    .into_iter()
                    .map(|item| lower_item_predicate(&name, item))
                    .collect::<Result<_>>()?;
                let condition = Box::leak(Box::new(InventoryChangedCondition {
                    items: items.leak(),
                    slots: None,
                }));
                let custom_data = if custom_data.iter().any(Option::is_some) {
                    &*custom_data.leak()
                } else {
                    &[]
                };
                let condition = if player_location.is_some() || !custom_data.is_empty() {
                    AdvancementCondition::InventoryChangedFiltered {
                        condition,
                        custom_data,
                        player_location,
                    }
                } else {
                    AdvancementCondition::InventoryChanged(condition)
                };
                ("minecraft:inventory_changed", condition)
            }
            FabricCriterion::CuredZombieVillager { conditions } => (
                "minecraft:cured_zombie_villager",
                role_condition(conditions.known(&["player", "villager", "zombie"])),
            ),
            FabricCriterion::VillagerTrade { conditions } => (
                "minecraft:villager_trade",
                role_condition(conditions.known(&["player", "villager", "item"])),
            ),
            FabricCriterion::ItemUsedOnBlock { conditions } => (
                "minecraft:item_used_on_block",
                role_condition(conditions.known(&["player", "location"])),
            ),
            FabricCriterion::UsingItem { conditions } => (
                "minecraft:using_item",
                role_condition(conditions.known(&["player", "item"])),
            ),
            FabricCriterion::ThrownItemPickedUpByEntity { conditions } => (
                "minecraft:thrown_item_picked_up_by_entity",
                role_condition(conditions.known(&["player", "item", "entity"])),
            ),
            FabricCriterion::EnterBlock { conditions } => (
                "minecraft:enter_block",
                role_condition(conditions.known(&["player", "block", "state"])),
            ),
            FabricCriterion::EntityHurtPlayer { conditions } => (
                "minecraft:entity_hurt_player",
                role_condition(conditions.known(&["player", "damage"])),
            ),
            FabricCriterion::SleptInBed { .. } => {
                ("minecraft:slept_in_bed", AdvancementCondition::SleptInBed)
            }
            FabricCriterion::ConsumeItem { conditions } => {
                let (item, data) = conditions
                    .item
                    .map(|item| lower_item_predicate(&name, item))
                    .transpose()?
                    .unwrap_or_default();
                let condition = match data {
                    Some(data) => AdvancementCondition::ConsumeItemWithCustomData {
                        item,
                        custom_data: Box::leak(Box::new(data)),
                    },
                    None => AdvancementCondition::ConsumeItem(item),
                };
                ("minecraft:consume_item", condition)
            }
            FabricCriterion::RecipeUnlocked { conditions } => {
                let recipes: Vec<&'static str> = conditions
                    .recipes
                    .into_names()
                    .into_iter()
                    .map(|id| &*id.leak())
                    .collect();
                (
                    "minecraft:recipe_unlocked",
                    AdvancementCondition::RecipeUnlockedAny(recipes.leak()),
                )
            }
            FabricCriterion::PlayerGeneratesContainerLoot { conditions } => (
                "minecraft:player_generates_container_loot",
                AdvancementCondition::PlayerGeneratesContainerLootAny(leak_resource_ids(
                    conditions.loot_tables.into_names(),
                )),
            ),
            FabricCriterion::Location { conditions } => match conditions.player {
                pumpkin_hybrid_compat::worldgen::AdvancementLocationPlayer::Raw(player) => (
                    "minecraft:location",
                    AdvancementCondition::Raw(
                        serde_json::json!({ "player": player.0 }).to_string().leak(),
                    ),
                ),
                pumpkin_hybrid_compat::worldgen::AdvancementLocationPlayer::Typed(
                    AdvancementPlayerCondition::EntityProperties(player),
                ) => (
                    "minecraft:location",
                    AdvancementCondition::LocationSteppingOn(block_selectors(
                        &name,
                        player.into_blocks(),
                    )?),
                ),
                pumpkin_hybrid_compat::worldgen::AdvancementLocationPlayer::Typed(
                    AdvancementPlayerCondition::LocationCheck { predicate, .. },
                ) => {
                    if let Some(biome) = &predicate.biomes {
                        let known = if let Some(tag) = biome.strip_prefix('#') {
                            get_tag_values(RegistryKey::WorldgenBiome, tag).is_some()
                        } else {
                            pumpkin_data::biome_registry::by_name(biome).is_some()
                        };
                        if !known {
                            return Err(format!(
                                "criteria.{name}: bioma o etiqueta desconocido {biome}"
                            )
                            .into());
                        }
                    }
                    if let Some(structure) = &predicate.structures {
                        let known = if let Some(tag) = structure.strip_prefix('#') {
                            get_tag_values(RegistryKey::WorldgenStructure, tag).is_some()
                                || get_tag_values(
                                    RegistryKey::WorldgenStructure,
                                    &format!("minecraft:{tag}"),
                                )
                                .is_some()
                        } else {
                            StructureKeys::from_name(structure).is_some()
                        };
                        if !known {
                            return Err(format!(
                                "criteria.{name}: estructura o etiqueta desconocida {structure}"
                            )
                            .into());
                        }
                    }
                    let location = Box::leak(Box::new(LocationCondition {
                        biome: predicate.biomes.map(|biome| &*biome.leak()),
                        dimension: predicate.dimension.map(|dimension| &*dimension.leak()),
                        structure: predicate.structures.map(|structure| &*structure.leak()),
                        ..LocationCondition::default()
                    }));
                    let condition = if predicate.position.is_some()
                        || predicate.block.is_some()
                        || predicate.light.is_some()
                    {
                        let blocks = predicate
                            .block
                            .map(|block| block_selectors(&name, block.into_blocks()))
                            .transpose()?;
                        AdvancementCondition::LocationFiltered(Box::leak(Box::new(
                            LocationFilters {
                                location,
                                axes: predicate.position.map_or([None; 3], |p| p.bounds()),
                                blocks,
                                light: predicate.light.map(|light| light.bounds()),
                            },
                        )))
                    } else {
                        AdvancementCondition::Location(location)
                    };
                    ("minecraft:location", condition)
                }
            },
        };
        criteria.push(AdvancementCriterion {
            name: name.leak(),
            trigger,
            conditions,
        });
    }
    let names: Vec<_> = criteria.iter().map(|criterion| criterion.name).collect();
    let requirements: Vec<&'static [&'static str]> = match definition.requirements {
        Some(groups) => groups
            .into_iter()
            .map(|group| {
                &*group
                    .into_iter()
                    .map(|member| {
                        names
                            .iter()
                            .copied()
                            .find(|name| *name == member)
                            .expect("validated criterion")
                    })
                    .collect::<Vec<_>>()
                    .leak()
            })
            .collect(),
        None => names.iter().map(|name| &*vec![*name].leak()).collect(),
    };
    Ok(Advancement {
        id,
        parent,
        display,
        send_telemetry: definition.sends_telemetry_event,
        reward: Box::leak(Box::new(AdvancementReward {
            experience: definition.rewards.experience,
            recipes: definition
                .rewards
                .recipes
                .into_iter()
                .map(|id| &*id.leak())
                .collect::<Vec<_>>()
                .leak(),
        })),
        requirements: requirements.leak(),
        criteria: names.leak(),
        criteria_definitions: criteria.leak(),
    })
}

/// A trigger's role conditions for the engine, which checks them with the trigger's participants.
fn role_condition(
    conditions: pumpkin_hybrid_compat::worldgen::AdvancementRoleConditions,
) -> AdvancementCondition {
    AdvancementCondition::Raw(
        Value::Object(conditions.0.into_iter().collect())
            .to_string()
            .leak(),
    )
}

fn leak_resource_ids(ids: Vec<String>) -> &'static [&'static str] {
    ids.into_iter()
        .map(|id| &*id.leak())
        .collect::<Vec<_>>()
        .leak()
}

fn block_selectors(name: &str, selectors: Vec<String>) -> Result<&'static [&'static str]> {
    for id in &selectors {
        if !id.starts_with('#') && Block::from_name(id).is_none() {
            return Err(format!("criteria.{name}: bloque desconocido {id}").into());
        }
    }
    Ok(leak_resource_ids(selectors))
}

fn combat_location(location: Option<CombatLocation>) -> CombatLocationCondition {
    location.map_or_else(CombatLocationCondition::default, |location| {
        CombatLocationCondition {
            biome: location.biomes.map(|id| &*id.leak()),
            dimension: location.dimension.map(|id| &*id.leak()),
        }
    })
}

fn lower_item_predicate(
    name: &str,
    item: AdvancementItemPredicate,
) -> Result<(ItemCondition, Option<NbtCompound>)> {
    let tag = item.item_tag().map(|tag| &*tag.to_owned().leak());
    let keys = if tag.is_some() {
        &[]
    } else {
        item.items
            .map(|ids| leak_resource_ids(ids.into_names()))
            .unwrap_or_default()
    };
    let (min, max) = item
        .count
        .as_ref()
        .map_or((None, None), |count| count.bounds());
    let data = item
        .predicates
        .custom_data
        .map(parse_custom_data)
        .transpose()
        .map_err(|error| format!("criteria.{name}: {error}"))?;
    Ok((
        ItemCondition {
            items: keys,
            tag,
            count_min: min.map(i64::from),
            count_max: max.map(i64::from),
            ..ItemCondition::default()
        },
        data,
    ))
}

fn parse_custom_data(predicate: CustomDataPredicate) -> Result<NbtCompound> {
    let tag = match predicate {
        CustomDataPredicate::Compound(map) => json_nbt(Value::Object(map))
            .ok_or("custom_data: el JSON contiene un valor NBT inválido")?,
        CustomDataPredicate::Snbt(text) => {
            let mut reader = StringReader::new(text);
            let tag = SnbtParser::parse_for_commands(&mut reader)
                .map_err(|_| format!("custom_data: SNBT inválido en byte {}", reader.cursor()))?;
            reader.skip_whitespace();
            if reader.can_read_byte() {
                return Err("custom_data: contenido después del compuesto SNBT".into());
            }
            tag
        }
    };
    match tag {
        NbtTag::Compound(compound) => Ok(compound),
        _ => Err("custom_data requiere un compuesto NBT".into()),
    }
}

fn json_nbt(value: Value) -> Option<NbtTag> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(value) => NbtTag::Byte(i8::from(value)),
        Value::Number(value) => json_number_nbt(&value)?,
        Value::String(value) => NbtTag::String(value.into()),
        Value::Array(values) => {
            NbtTag::List(values.into_iter().map(json_nbt).collect::<Option<_>>()?)
        }
        Value::Object(values) => {
            let mut compound = NbtCompound::new();
            for (key, value) in values {
                compound.put(&key, json_nbt(value)?);
            }
            NbtTag::Compound(compound)
        }
    })
}

fn json_number_nbt(number: &Number) -> Option<NbtTag> {
    let decimal = number.as_f64()?;
    let integral = number.as_i64().or_else(|| {
        (number.is_f64()
            && decimal.fract() == 0.0
            && decimal >= i64::MIN as f64
            && decimal < i64::MAX as f64)
            .then_some(decimal as i64)
    });
    Some(if let Some(integer) = integral {
        if let Ok(value) = i8::try_from(integer) {
            NbtTag::Byte(value)
        } else if let Ok(value) = i16::try_from(integer) {
            NbtTag::Short(value)
        } else if let Ok(value) = i32::try_from(integer) {
            NbtTag::Int(value)
        } else {
            NbtTag::Long(integer)
        }
    } else if f64::from(decimal as f32) == decimal {
        NbtTag::Float(decimal as f32)
    } else {
        NbtTag::Double(decimal)
    })
}
