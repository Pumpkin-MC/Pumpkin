use super::{ContextPredicate, CriterionConditions, MobEffectsPredicate, Value};

impl CriterionConditions {
    /// Compiles validated, resolved conditions without dropping unsupported constraints.
    pub(crate) fn compile(trigger: &str, value: &Value) -> Self {
        let mut body = value.clone();
        let player = body
            .as_object_mut()
            .and_then(|fields| fields.remove("player"))
            .filter(|value| !value.is_null());
        let conditions = Self::compile_body(trigger, &body);
        let mut paths = conditions.unsupported_paths().to_vec();
        let predicate = player.as_ref().and_then(ContextPredicate::compile);
        if player.is_some() && predicate.is_none() {
            paths.push("player".to_owned());
        }
        if !paths.is_empty() {
            return Self::Unsupported {
                conditions: value.clone(),
                paths,
            };
        }
        match predicate {
            Some(predicate) => Self::WithPlayer {
                predicate,
                conditions: Box::new(conditions),
            },
            None => conditions,
        }
    }

    fn compile_body(trigger: &str, value: &Value) -> Self {
        let mut paths = Vec::new();
        let Some(fields) = value.as_object() else {
            return Self::Unsupported {
                conditions: value.clone(),
                paths: vec!["$".to_owned()],
            };
        };
        if let Some(compiled) = Self::compile_contextual(trigger, value, fields) {
            return compiled;
        }
        for (name, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
            let supported = match (trigger, name.as_str()) {
                ("minecraft:inventory_changed", "items") => {
                    if let Some(items) = value.as_array() {
                        for (index, item) in items.iter().enumerate() {
                            item_constraints(item, &format!("items[{index}]"), true, &mut paths);
                        }
                        true
                    } else {
                        false
                    }
                }
                ("minecraft:inventory_changed", "slots") => {
                    value.as_object().is_some_and(|slots| {
                        ["empty", "full", "occupied"]
                            .iter()
                            .all(|key| slots.get(*key).is_none_or(int_bounds))
                    })
                }
                ("minecraft:changed_dimension", "from" | "to") => value.is_string(),
                ("minecraft:enter_block" | "minecraft:slide_down_block", "blocks") => {
                    resolved_ids(value)
                }
                ("minecraft:construct_beacon", "level") => int_bounds(value),
                ("minecraft:spear_mobs", "count") => value
                    .as_i64()
                    .is_some_and(|count| (1..=i64::from(i32::MAX)).contains(&count)),
                ("minecraft:enchanted_item", "levels") => int_bounds(value),
                ("minecraft:player_generates_container_loot", "loot_tables") => {
                    loot_table_holders(value)
                }
                ("minecraft:player_killed_entity", "entity") => entity_constraints(value),
                ("minecraft:player_killed_entity", "killing_blow") => damage_constraints(value),
                (
                    "minecraft:consume_item"
                    | "minecraft:filled_bucket"
                    | "minecraft:used_totem"
                    | "minecraft:shot_crossbow",
                    "item",
                ) => {
                    item_constraints(value, "item", false, &mut paths);
                    true
                }
                ("minecraft:recipe_crafted" | "minecraft:recipe_unlocked", "recipes") => {
                    loot_table_holders(value)
                }
                ("minecraft:recipe_crafted", "ingredients") => {
                    value.as_array().is_some_and(Vec::is_empty)
                }
                _ => false,
            };
            if !supported {
                paths.push(name.clone());
            }
        }
        if paths.is_empty() {
            let compiled = Self::from_value(trigger, value);
            if matches!(compiled, Self::Custom { .. }) {
                Self::Unsupported {
                    conditions: value.clone(),
                    paths: vec!["trigger".to_owned()],
                }
            } else {
                compiled
            }
        } else {
            Self::Unsupported {
                conditions: value.clone(),
                paths,
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Each arm decodes a different trigger payload"
    )]
    fn compile_contextual(
        trigger: &str,
        value: &Value,
        fields: &serde_json::Map<String, Value>,
    ) -> Option<Self> {
        let compile_entity = |name| compile_field(fields, name, ContextPredicate::compile);
        let compile_item =
            |name| compile_field(fields, name, super::context::StackPredicate::compile);
        let compile_bounds = |name: &str| {
            fields
                .get(name)
                .filter(|value| !value.is_null())
                .map(|value| {
                    if int_bounds(value) {
                        super::IntBounds::from_value(value).ok_or_else(|| name.to_owned())
                    } else {
                        Err(name.to_owned())
                    }
                })
                .transpose()
        };
        let entity_conditions = match trigger {
            "minecraft:killed_by_arrow" => {
                let victims = compile_field(fields, "victims", |value| {
                    value
                        .as_array()?
                        .iter()
                        .map(ContextPredicate::compile)
                        .collect::<Option<Vec<_>>>()
                });
                match (
                    victims,
                    compile_bounds("unique_entity_types"),
                    compile_item("fired_from_weapon"),
                ) {
                    (Ok(victims), Ok(unique_types), Ok(weapon)) => {
                        return Some(Self::ArrowKills {
                            victims: victims.unwrap_or_default(),
                            unique_types,
                            weapon: weapon.map(Box::new),
                        });
                    }
                    (victims, types, weapon) => [victims.err(), types.err(), weapon.err()],
                }
            }

            "minecraft:channeled_lightning" => match compile_field(fields, "victims", |value| {
                value
                    .as_array()?
                    .iter()
                    .map(ContextPredicate::compile)
                    .collect::<Option<Vec<_>>>()
            }) {
                Ok(victims) => {
                    return Some(Self::ChanneledLightningVictims(victims.unwrap_or_default()));
                }
                Err(path) => [Some(path), None, None],
            },
            "minecraft:lightning_strike" => {
                match (compile_entity("lightning"), compile_entity("bystander")) {
                    (Ok(lightning), Ok(bystander)) => {
                        return Some(Self::LightningStrikeContext {
                            lightning: lightning.map(Box::new),
                            bystander: bystander.map(Box::new),
                        });
                    }
                    (lightning, bystander) => [lightning.err(), bystander.err(), None],
                }
            }

            "minecraft:player_hurt_entity" | "minecraft:entity_hurt_player" => {
                let damage =
                    compile_field(fields, "damage", super::DamageContextPredicate::compile);
                match (damage, compile_entity("entity")) {
                    (Ok(damage), Ok(entity)) => {
                        return Some(Self::DamageEvent {
                            damage: damage.map(Box::new),
                            entity,
                        });
                    }
                    (damage, entity) => [damage.err(), entity.err(), None],
                }
            }
            "minecraft:entity_killed_player"
            | "minecraft:kill_mob_near_sculk_catalyst"
            | "minecraft:player_killed_entity" => {
                let blow = compile_field(
                    fields,
                    "killing_blow",
                    super::DamageSourceContextPredicate::compile,
                );
                match (compile_entity("entity"), blow) {
                    (Ok(entity), Ok(killing_blow)) => {
                        return Some(Self::KilledByEntity {
                            entity,
                            killing_blow: killing_blow.map(Box::new),
                        });
                    }
                    (entity, blow) => [entity.err(), blow.err(), None],
                }
            }

            "minecraft:using_item"
            | "minecraft:consume_item"
            | "minecraft:filled_bucket"
            | "minecraft:used_totem"
            | "minecraft:shot_crossbow" => match compile_item("item") {
                Ok(item) => return Some(Self::StackEvent(item)),
                Err(path) => [Some(path), None, None],
            },
            "minecraft:inventory_changed" => {
                let items = compile_field(fields, "items", |value| {
                    value
                        .as_array()?
                        .iter()
                        .map(super::context::StackPredicate::compile)
                        .collect::<Option<Vec<_>>>()
                });
                let slots = compile_field(fields, "slots", |value| {
                    let slots = value.as_object()?;
                    let bounds = |name| {
                        compile_field(slots, name, |value| {
                            int_bounds(value)
                                .then(|| super::IntBounds::from_value(value))
                                .flatten()
                        })
                        .ok()
                    };
                    Some(super::InventorySlotsPredicate {
                        empty: bounds("empty")?,
                        full: bounds("full")?,
                        occupied: bounds("occupied")?,
                    })
                });
                match (items, slots) {
                    (Ok(items), Ok(slots)) => {
                        return Some(Self::InventoryStackEvent {
                            items: items.unwrap_or_default(),
                            slots,
                        });
                    }
                    (items, slots) => [items.err(), slots.err(), None],
                }
            }
            "minecraft:enchanted_item" => match (compile_item("item"), compile_bounds("levels")) {
                (Ok(item), Ok(levels)) => return Some(Self::EnchantedStack { item, levels }),
                (item, levels) => [item.err(), levels.err(), None],
            },
            "minecraft:brewed_potion" => {
                match compile_field(fields, "potion", super::context::PotionPredicate::compile) {
                    Ok(potion) => return Some(Self::BrewedPotionContents(potion)),
                    Err(path) => [Some(path), None, None],
                }
            }
            "minecraft:used_ender_eye" => {
                match compile_field(fields, "distance", super::context::double_bounds) {
                    Ok(distance) => return Some(Self::EnderEyeDistance(distance)),
                    Err(path) => [Some(path), None, None],
                }
            }
            "minecraft:default_block_use" | "minecraft:any_block_use" => {
                match compile_entity("location") {
                    Ok(location) => return Some(Self::BlockUse(location)),
                    Err(path) => [Some(path), None, None],
                }
            }
            "minecraft:enter_block" | "minecraft:slide_down_block" => {
                match super::ContextBlock::compile(value, false) {
                    Some(block) => return Some(Self::BlockContact(block)),
                    None => [Some("block/state".to_owned()), None, None],
                }
            }

            "minecraft:nether_travel"
            | "minecraft:ride_entity_in_lava"
            | "minecraft:levitation"
            | "minecraft:fall_from_height"
            | "minecraft:fall_after_explosion" => {
                let (allows_start, allows_duration, allows_cause) = match trigger {
                    "minecraft:levitation" => (false, true, false),
                    "minecraft:fall_after_explosion" => (true, false, true),
                    _ => (true, false, false),
                };
                let invalid: Vec<_> = fields
                    .keys()
                    .filter(|name| {
                        !matches!(name.as_str(), "distance")
                            && !(allows_start && name.as_str() == "start_position")
                            && !(allows_duration && name.as_str() == "duration")
                            && !(allows_cause && name.as_str() == "cause")
                    })
                    .cloned()
                    .collect();
                if !invalid.is_empty() {
                    return Some(Self::Unsupported {
                        conditions: value.clone(),
                        paths: invalid,
                    });
                }
                let distance = compile_field(fields, "distance", super::context::distance_bounds);
                let start_position = if allows_start {
                    compile_field(fields, "start_position", super::ContextLocation::compile)
                } else {
                    Ok(None)
                };
                match (
                    start_position,
                    distance,
                    if allows_duration {
                        compile_bounds("duration")
                    } else {
                        Ok(None)
                    },
                    if allows_cause {
                        compile_entity("cause")
                    } else {
                        Ok(None)
                    },
                ) {
                    (Ok(start_position), Ok(distance), Ok(duration), Ok(cause)) => {
                        return Some(Self::TravelDistance {
                            start_position,
                            distance: distance.map(Box::new),
                            duration,
                            cause: cause.map(Box::new),
                        });
                    }
                    (start, distance, duration, cause) => [
                        start.err().or_else(|| cause.err()),
                        distance.err(),
                        duration.err(),
                    ],
                }
            }
            "minecraft:recipe_crafted" | "minecraft:crafter_recipe_crafted" => {
                let recipes = fields
                    .get("recipes")
                    .filter(|value| loot_table_holders(value))
                    .and_then(|value| {
                        if value.is_object() {
                            Some(super::TagOrIdMatcher {
                                patterns: Vec::new(),
                                match_none: true,
                            })
                        } else {
                            super::TagOrIdMatcher::from_value(value)
                        }
                    });
                let ingredients = fields
                    .get("ingredients")
                    .filter(|value| !value.is_null())
                    .map_or_else(
                        || Some(Vec::new()),
                        |value| {
                            value
                                .as_array()?
                                .iter()
                                .map(super::context::StackPredicate::compile)
                                .collect()
                        },
                    );
                match (recipes, ingredients) {
                    (Some(recipes), Some(ingredients)) => {
                        return Some(Self::RecipeCraft {
                            recipes,
                            ingredients,
                        });
                    }
                    (recipes, ingredients) => [
                        recipes.is_none().then(|| "recipes".to_owned()),
                        ingredients.is_none().then(|| "ingredients".to_owned()),
                        None,
                    ],
                }
            }

            "minecraft:player_interacted_with_entity"
            | "minecraft:thrown_item_picked_up_by_player"
            | "minecraft:thrown_item_picked_up_by_entity"
            | "minecraft:player_sheared_equipment" => {
                match (compile_entity("entity"), compile_item("item")) {
                    (Ok(entity), Ok(item)) => return Some(Self::EntityItemEvent { entity, item }),
                    (entity, item) => [entity.err(), item.err(), None],
                }
            }

            "minecraft:item_durability_changed" => match (
                compile_item("item"),
                compile_bounds("durability"),
                compile_bounds("delta"),
            ) {
                (Ok(item), Ok(durability), Ok(delta)) => {
                    return Some(Self::DurabilityChange {
                        item,
                        durability,
                        delta,
                    });
                }
                (item, durability, delta) => [item.err(), durability.err(), delta.err()],
            },
            "minecraft:bee_nest_destroyed" => {
                let blocks = fields.get("blocks").filter(|value| !value.is_null());
                let properties = compile_field(fields, "state", |value| {
                    value
                        .as_object()?
                        .iter()
                        .map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
                        .collect::<Option<Vec<_>>>()
                });
                match (
                    blocks.is_none_or(resolved_ids),
                    properties,
                    compile_item("item"),
                    compile_bounds("num_bees_inside"),
                ) {
                    (true, Ok(properties), Ok(item), Ok(occupants)) => {
                        return Some(Self::DestroyedBeeNest {
                            blocks: blocks.and_then(super::TagOrIdMatcher::from_value),
                            properties: properties.unwrap_or_default(),
                            item,
                            occupants,
                        });
                    }
                    (valid, properties, item, occupants) => [
                        (!valid)
                            .then(|| "blocks".to_owned())
                            .or_else(|| properties.err()),
                        item.err(),
                        occupants.err(),
                    ],
                }
            }

            "minecraft:target_hit" => {
                let signal = fields
                    .get("signal_strength")
                    .filter(|value| !value.is_null());
                match (signal.is_none_or(int_bounds), compile_entity("projectile")) {
                    (true, Ok(projectile)) => {
                        return Some(Self::TargetImpact {
                            signal: signal.and_then(super::IntBounds::from_value),
                            projectile,
                        });
                    }
                    (valid, projectile) => [
                        (!valid).then(|| "signal_strength".to_owned()),
                        projectile.err(),
                        None,
                    ],
                }
            }
            "minecraft:fishing_rod_hooked" => match (
                compile_item("rod"),
                compile_entity("entity"),
                compile_item("item"),
            ) {
                (Ok(rod), Ok(entity), Ok(item)) => {
                    return Some(Self::FishingCatch { rod, entity, item });
                }
                (rod, entity, item) => [rod.err(), entity.err(), item.err()],
            },
            "minecraft:bred_animals" => {
                match (
                    compile_entity("parent"),
                    compile_entity("partner"),
                    compile_entity("child"),
                ) {
                    (Ok(parent), Ok(partner), Ok(child)) => {
                        return Some(Self::BreedEntities {
                            parent,
                            partner,
                            child,
                        });
                    }
                    (parent, partner, child) => [parent.err(), partner.err(), child.err()],
                }
            }
            "minecraft:effects_changed" => {
                let effects = fields.get("effects").filter(|value| !value.is_null());
                let effects_valid = effects.is_none_or(|value| {
                    value.as_object().is_some_and(|effects| {
                        effects.values().all(|effect| {
                            effect.as_object().is_some_and(|fields| {
                                ["amplifier", "duration"]
                                    .iter()
                                    .all(|key| fields.get(*key).is_none_or(int_bounds))
                                    && ["ambient", "visible"].iter().all(|key| {
                                        fields.get(*key).is_none_or(|value| {
                                            value.is_null() || value.is_boolean()
                                        })
                                    })
                            })
                        })
                    })
                });
                match (effects_valid, compile_entity("source")) {
                    (true, Ok(source)) => {
                        return Some(Self::EffectsChangeContext {
                            effects: effects.map_or_else(
                                MobEffectsPredicate::default,
                                MobEffectsPredicate::from_value,
                            ),
                            source,
                        });
                    }
                    (effects_valid, source) => [
                        (!effects_valid).then(|| "effects".to_owned()),
                        source.err(),
                        None,
                    ],
                }
            }
            "minecraft:placed_block"
            | "minecraft:item_used_on_block"
            | "minecraft:allay_drop_item_on_block" => match compile_entity("location") {
                Ok(Some(location)) => return Some(Self::BlockLocation(location)),
                Ok(None) => [None, None, None],
                Err(path) => [Some(path), None, None],
            },
            "minecraft:summoned_entity" => match compile_entity("entity") {
                Ok(Some(entity)) => return Some(Self::EntitySummon(entity)),
                Ok(None) => [None, None, None],
                Err(path) => [Some(path), None, None],
            },
            "minecraft:tame_animal" => match compile_entity("entity") {
                Ok(Some(entity)) => return Some(Self::TameEntity(entity)),
                Ok(None) => [None, None, None],
                Err(path) => [Some(path), None, None],
            },
            _ => [None, None, None],
        };
        entity_conditions
            .iter()
            .any(Option::is_some)
            .then(|| Self::Unsupported {
                conditions: value.clone(),
                paths: entity_conditions.into_iter().flatten().collect(),
            })
    }

    pub fn is_supported(&self) -> bool {
        match self {
            Self::WithPlayer { conditions, .. } => conditions.is_supported(),
            Self::Unsupported { .. } | Self::Custom { .. } => false,
            _ => true,
        }
    }

    pub fn trigger_conditions(&self) -> &Self {
        match self {
            Self::WithPlayer { conditions, .. } => conditions.trigger_conditions(),
            _ => self,
        }
    }

    pub fn unsupported_paths(&self) -> &[String] {
        match self {
            Self::Unsupported { paths, .. } => paths,
            _ => &[],
        }
    }
}

fn compile_field<T>(
    fields: &serde_json::Map<String, Value>,
    name: &str,
    decode: impl FnOnce(&Value) -> Option<T>,
) -> Result<Option<T>, String> {
    fields
        .get(name)
        .filter(|value| !value.is_null())
        .map(|value| decode(value).ok_or_else(|| name.to_owned()))
        .transpose()
}

pub(super) fn resolved_ids(value: &Value) -> bool {
    let direct = |value: &Value| value.as_str().is_some_and(|id| !id.starts_with('#'));
    value
        .as_array()
        .map_or_else(|| direct(value), |values| values.iter().all(direct))
}

pub(super) fn item_constraints(value: &Value, path: &str, count: bool, paths: &mut Vec<String>) {
    let Some(fields) = value.as_object() else {
        paths.push(path.to_owned());
        return;
    };
    for (name, value) in fields.iter().filter(|(_, value)| !value.is_null()) {
        let supported = match name.as_str() {
            "items" => resolved_ids(value),
            "count" => count && int_bounds(value),
            "components" | "predicates" => value.as_object().is_some_and(serde_json::Map::is_empty),
            // ItemPredicate.CODEC ignores unknown record fields.
            _ => true,
        };
        if !supported {
            paths.push(format!("{path}.{name}"));
        }
    }
}

pub(super) fn int_bounds(value: &Value) -> bool {
    value.is_null()
        || value.as_i64().is_some()
        || value.as_object().is_some_and(|fields| {
            ["min", "max"].iter().all(|key| {
                fields
                    .get(*key)
                    .is_none_or(|value| value.is_null() || value.as_i64().is_some())
            }) && fields
                .get("min")
                .and_then(Value::as_i64)
                .zip(fields.get("max").and_then(Value::as_i64))
                .is_none_or(|(min, max)| min <= max)
        })
}

fn entity_constraints(value: &Value) -> bool {
    entity_predicate(value).is_some()
}

pub(super) fn entity_predicate(value: &Value) -> Option<super::ContextEntity> {
    let fields = value.as_object()?;
    let condition = fields
        .get("type")
        .and_then(Value::as_str)
        .map(|kind| kind.strip_prefix("minecraft:").unwrap_or(kind));
    if condition == Some("entity_properties") {
        if fields.get("entity").and_then(Value::as_str) != Some("this") {
            return None;
        }
        return fields
            .get("predicate")
            .filter(|value| !value.is_null())
            .map_or_else(
                || Some(super::ContextEntity(Vec::new())),
                super::ContextEntity::compile,
            );
    }
    super::ContextEntity::compile(value)
}

fn raw_entity_constraints(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.iter().all(|(name, value)| {
            value.is_null()
                || matches!(name.as_str(), "minecraft:entity_type") && resolved_ids(value)
        })
    })
}

fn damage_constraints(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        fields.iter().all(|(name, value)| {
            value.is_null()
                || match name.as_str() {
                    "direct_entity" => raw_entity_constraints(value),
                    "tags" => value.as_array().is_some_and(|tags| {
                        tags.iter().all(|tag| {
                            tag.get("id").is_some_and(resolved_ids)
                                && tag.get("expected").is_some_and(Value::is_boolean)
                        })
                    }),
                    _ => false,
                }
        })
    })
}

fn loot_table_holders(value: &Value) -> bool {
    match value {
        Value::Object(_) => true,
        Value::Array(values) => values
            .iter()
            .all(|value| value.is_object() || value.is_string() && resolved_ids(value)),
        _ => resolved_ids(value),
    }
}

#[cfg(test)]
mod tests {
    use super::CriterionConditions;
    use crate::advancement_condition::{ContextEntity, EntityPart};
    use serde_json::json;

    #[test]
    fn travel_conditions_reject_fields_from_other_distance_triggers() {
        let cause = json!({
            "type": "minecraft:entity_properties",
            "entity": "this",
            "predicate": {}
        });
        for (trigger, body) in [
            ("minecraft:levitation", json!({"cause": cause.clone()})),
            (
                "minecraft:levitation",
                json!({"start_position": {"block": {"blocks": "minecraft:stone"}}}),
            ),
            ("minecraft:nether_travel", json!({"duration": 20})),
            (
                "minecraft:fall_from_height",
                json!({"cause": cause.clone()}),
            ),
        ] {
            let compiled = CriterionConditions::compile(trigger, &body);
            assert!(!compiled.is_supported(), "{trigger} accepted {body}");
            assert!(!compiled.unsupported_paths().is_empty());
        }

        let fall = CriterionConditions::compile(
            "minecraft:fall_after_explosion",
            &json!({"cause": cause}),
        );
        assert!(fall.is_supported());
        assert!(matches!(
            fall,
            CriterionConditions::TravelDistance { cause: Some(_), .. }
        ));
    }

    #[test]
    fn entity_properties_rejects_an_unknown_target_without_a_predicate() {
        let compiled = CriterionConditions::compile(
            "minecraft:started_riding",
            &json!({"player": {"type": "minecraft:entity_properties", "entity": "foo"}}),
        );
        assert!(!compiled.is_supported());
    }

    #[test]
    fn unknown_nested_predicate_fields_fail_closed() {
        for entity in [
            json!({"location": {"unknown": true}}),
            json!({"location": {"position": {"unknown": 10}}}),
            json!({"location": {"block": {"unknown": true}}}),
            json!({"location": {"light": {"unknown": 10}}}),
            json!({"equipment": {"unknown": {}}}),
            json!({"distance": {"unknown": 10}}),
            json!({"flags": {"unknown": true}}),
        ] {
            let compiled = CriterionConditions::compile(
                "minecraft:started_riding",
                &json!({"player": {
                    "type": "minecraft:entity_properties", "entity": "this", "predicate": entity
                }}),
            );
            assert!(!compiled.is_supported(), "{entity}");
        }
        for damage in [json!({"unknown": true}), json!({"type": {"unknown": true}})] {
            let compiled = CriterionConditions::compile(
                "minecraft:entity_hurt_player",
                &json!({"damage": damage}),
            );
            assert!(!compiled.is_supported(), "{damage}");
        }
    }

    #[test]
    fn invalid_inventory_slot_bounds_fail_closed() {
        let compiled = CriterionConditions::compile(
            "minecraft:inventory_changed",
            &json!({"slots": {"full": {"min": "not-a-number"}}}),
        );
        assert!(!compiled.is_supported());
        assert_eq!(compiled.unsupported_paths(), ["slots"]);
    }

    #[test]
    fn killed_entity_keeps_nested_source_predicates_and_rejects_unknown_tags() {
        assert!(
            crate::tag::get_tag_values(
                crate::tag::RegistryKey::DamageType,
                "minecraft:is_projectile"
            )
            .is_some()
        );
        let compiled = CriterionConditions::compile(
            "minecraft:player_killed_entity",
            &json!({
                "entity": {
                    "type": "minecraft:entity_properties",
                    "entity": "this",
                    "predicate": {"minecraft:entity_type": "minecraft:skeleton"}
                },
                "killing_blow": {
                    "source_entity": {
                        "minecraft:entity_type": "minecraft:player",
                        "vehicle": {"minecraft:entity_type": "minecraft:boat"}
                    },
                    "is_direct": false,
                    "tags": [{"id": "#minecraft:is_projectile", "expected": true}]
                }
            }),
        );
        let blow = match compiled {
            CriterionConditions::KilledByEntity {
                killing_blow: Some(blow),
                ..
            } => blow,
            other => panic!("nested killed-entity predicate was dropped: {other:?}"),
        };
        assert!(matches!(
            blow.source_entity,
            Some(ContextEntity(parts))
                if parts.len() == 2
                    && parts.iter().any(|part| matches!(part, EntityPart::Vehicle(_)))
        ));
        assert_eq!(blow.is_direct, Some(false));
        assert_eq!(
            blow.tags,
            vec![(vec!["#minecraft:is_projectile".to_owned()], true)]
        );

        let invalid = CriterionConditions::compile(
            "minecraft:player_killed_entity",
            &json!({"killing_blow": {"tags": [{"id": "#minecraft:not_a_tag", "expected": true}]}}),
        );
        assert!(!invalid.is_supported());
    }
}
