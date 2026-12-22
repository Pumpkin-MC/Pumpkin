use pumpkin_util::identifier::Identifier;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

type DecodeResult = Result<(), String>;

/// Registry identities available while decoding a prepared definition snapshot.
#[derive(Default)]
pub struct DefinitionCodecContext {
    entries: BTreeMap<String, BTreeSet<Identifier>>,
    tags: BTreeMap<(String, Identifier), Vec<Identifier>>,
    builtin_registries: BTreeSet<String>,
    references: RefCell<BTreeSet<(String, Identifier)>>,
}

impl DefinitionCodecContext {
    pub fn new() -> Result<Self, String> {
        let mut result = Self::default();
        for (registry, id) in
            pumpkin_data::advancement_definition::BUILTIN_DEFINITION_REGISTRY_ENTRIES
        {
            result
                .entries
                .entry((*registry).to_owned())
                .or_default()
                .insert(Identifier::parse(id).map_err(|error| error.to_string())?);
            result.builtin_registries.insert((*registry).to_owned());
        }
        Ok(result)
    }

    fn predicate(&self, value: &mut Value) -> DecodeResult {
        if value.is_string() {
            return self.reference("minecraft:predicate", value);
        }
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            "minecraft:loot_condition_type",
            &mut Value::String(kind.to_string()),
        )?;
        match kind.path() {
            "inverted" => field(value, "term", true, |value| self.predicate(value)),
            "all_of" | "any_of" => field(value, "terms", true, |value| self.predicate_set(value)),
            "random_chance" => field(value, "chance", true, |value| {
                self.number_provider(value, false)
            }),
            "random_chance_with_enchanted_bonus" => {
                field(value, "unenchanted_chance", true, |value| {
                    let value = float(value)?;
                    if (0.0..=1.0).contains(&value) {
                        Ok(())
                    } else {
                        Err("Expected a chance between 0 and 1".to_owned())
                    }
                })?;
                field(value, "enchanted_chance", true, level_based_value)?;
                field(value, "enchantment", true, |value| {
                    self.reference("minecraft:enchantment", value)
                })
            }
            "entity_properties" => {
                field(value, "predicate", false, |value| self.entity(value))?;
                field(value, "entity", true, entity_target)
            }
            "killed_by_player" | "survives_explosion" => Ok(()),
            "entity_scores" => {
                field(value, "scores", true, |value| {
                    for (name, value) in record(value)? {
                        self.provider_range(value, true)
                            .map_err(|error| format!("{name}: {error}"))?;
                    }
                    Ok(())
                })?;
                field(value, "entity", true, entity_target)
            }
            "match_block" => self.block(value),
            "match_tool" => field(value, "predicate", false, |value| self.item(value)),
            "table_bonus" => {
                field(value, "enchantment", true, |value| {
                    self.reference("minecraft:enchantment", value)
                })?;
                field(value, "chances", true, |value| {
                    let entries = value.as_array_mut().ok_or("Expected a list")?;
                    if entries.is_empty() {
                        return Err("Expected a nonempty chance list".to_owned());
                    }
                    list(value, |value| float(value).map(|_| ()))
                })
            }
            "damage_source_properties" => {
                field(value, "predicate", false, |value| self.damage_source(value))
            }
            "location_check" => {
                field(value, "predicate", false, |value| self.location(value))?;
                fields(value, &["offsetX", "offsetY", "offsetZ"], |value| {
                    integer(value).map(|_| ())
                })
            }
            "weather_check" => fields(value, &["raining", "thundering"], boolean),
            "time_check" => {
                field(value, "clock", true, |value| {
                    self.reference("minecraft:world_clock", value)
                })?;
                field(value, "period", false, |value| {
                    let period = pumpkin_util::json::deserialize_java_long(&*value)
                        .map_err(|error| error.to_string())?;
                    *value = Value::from(period);
                    Ok(())
                })?;
                field(value, "value", true, |value| {
                    self.provider_range(value, true)
                })
            }
            "int_value_check" | "float_value_check" => {
                let integral = kind.path() == "int_value_check";
                field(value, "value", true, |value| {
                    self.number_provider(value, integral)
                })?;
                field(value, "test", true, |value| {
                    self.provider_range(value, integral)
                })
            }
            "enchantment_active_check" => field(value, "active", true, boolean),
            "environment_attribute_check" => self.environment_attribute_check(value),
            _ => Err(format!("Unknown loot condition {kind}")),
        }
    }

    fn predicate_set(&self, value: &mut Value) -> DecodeResult {
        self.inline_set("minecraft:predicate", value, |value| self.predicate(value))
    }

    fn environment_attribute_check(&self, value: &mut Value) -> DecodeResult {
        use pumpkin_data::environment_attribute::{EnvironmentAttribute, EnvironmentAttributeType};
        let id = identifier(
            value
                .get_mut("attribute")
                .ok_or("Missing field attribute")?,
        )?;
        let attribute = EnvironmentAttribute::from_name(&id.to_string())
            .ok_or("Unknown environment attribute")?;
        field(value, "value", true, |value| {
            match attribute.attribute_type() {
                EnvironmentAttributeType::Float | EnvironmentAttributeType::AngleDegrees => {
                    let number = float(value)?;
                    if attribute
                        .value_range()
                        .is_some_and(|(min, max)| !(min..=max).contains(&number))
                    {
                        return Err("Environment attribute value is outside its range".to_owned());
                    }
                    Ok(())
                }
                EnvironmentAttributeType::Integer => integer(value).map(|_| ()),
                EnvironmentAttributeType::Boolean => boolean(value),
                EnvironmentAttributeType::TriState => {
                    if value.is_boolean() {
                        Ok(())
                    } else {
                        choice(value, &["true", "false", "default"])
                    }
                }
                EnvironmentAttributeType::RgbColor => color(value, 3, true),
                EnvironmentAttributeType::ArgbColor => color(value, 4, true),
                EnvironmentAttributeType::MoonPhase => {
                    pumpkin_data::environment_attribute::MoonPhase::from_name(
                        value.as_str().ok_or("Expected a moon phase")?,
                    )
                    .map(|_| ())
                    .ok_or_else(|| "Unknown moon phase".to_owned())
                }
                EnvironmentAttributeType::Activity => self.reference("minecraft:activity", value),
                EnvironmentAttributeType::BedRule => {
                    record(value)?;
                    for name in ["can_sleep", "can_set_spawn"] {
                        field(value, name, true, |value| {
                            choice(value, &["always", "when_dark", "never"])
                        })?;
                    }
                    fields(value, &["destroy_on_use", "destroy_on_leave"], boolean)?;
                    field(value, "error_message", false, component)
                }
                EnvironmentAttributeType::Particle => self.particle(value),
                EnvironmentAttributeType::AmbientParticles => list(value, |value| {
                    record(value)?;
                    field(value, "particle", true, |value| self.particle(value))?;
                    field(value, "probability", true, unit_float)
                }),
                EnvironmentAttributeType::BackgroundMusic => {
                    record(value)?;
                    fields(value, &["default", "creative", "underwater"], |value| {
                        self.music(value)
                    })
                }
                EnvironmentAttributeType::AmbientSounds => self.ambient_sounds(value),
                EnvironmentAttributeType::MobSpawnSettings => self.mob_spawn_settings(value),
            }
        })
    }

    fn sound(&self, value: &mut Value) -> DecodeResult {
        if value.is_string() {
            return self.reference("minecraft:sound_event", value);
        }
        record(value)?;
        field(value, "sound_id", true, |value| {
            identifier(value).map(|_| ())
        })?;
        // SoundEvent.DIRECT_CODEC intentionally ignores an undecodable optional range.
        if let Some(range) = record(value)?.get_mut("range") {
            let _ = float(range);
        }
        Ok(())
    }

    fn music(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "sound", true, |value| self.sound(value))?;
        for name in ["min_delay", "max_delay"] {
            field(value, name, true, nonnegative_integer)?;
        }
        field(value, "replace_current_music", false, boolean)
    }

    fn ambient_sounds(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "loop", false, |value| self.sound(value))?;
        field(value, "mood", false, |value| {
            record(value)?;
            field(value, "sound", true, |value| self.sound(value))?;
            for name in ["tick_delay", "block_search_extent"] {
                field(value, name, true, |value| integer(value).map(|_| ()))?;
            }
            field(value, "offset", true, double)
        })?;
        field(value, "additions", false, |value| {
            let entry = |value: &mut Value| {
                record(value)?;
                field(value, "sound", true, |value| self.sound(value))?;
                field(value, "tick_chance", true, double)
            };
            if value.is_array() {
                list(value, entry)
            } else {
                entry(value)
            }
        })
    }

    fn item_template(value: &mut Value) -> DecodeResult {
        use pumpkin_data::advancement_definition::ItemStackTemplate;
        if !value.is_string() {
            record(value)?;
            for name in ["count", "components"] {
                if record(value)?.get(name).is_some_and(Value::is_null) {
                    record(value)?.remove(name);
                }
            }
        }
        let template: ItemStackTemplate =
            serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
        if !(1..=99).contains(&template.count()) {
            return Err("Item count must be between 1 and 99".to_owned());
        }
        if value.is_object() {
            value["count"] = Value::from(template.count());
        }
        template.to_item_stack().map(|_| ())
    }

    fn particle(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            "minecraft:particle_type",
            &mut Value::String(kind.to_string()),
        )?;
        match kind.path() {
            "block" | "block_marker" | "falling_dust" | "dust_pillar" | "block_crumble" => {
                field(value, "block_state", true, |value| self.block_state(value))
            }
            "geyser" | "geyser_plume" => field(value, "water_blocks", true, positive_integer),
            "geyser_base" | "geyser_poof" => {
                field(value, "water_blocks", true, positive_integer)?;
                field(value, "burst_impulse_base", true, |value| {
                    float(value).map(|_| ())
                })
            }
            "dragon_breath" => field(value, "power", false, |value| float(value).map(|_| ())),
            "dust" | "dust_color_transition" => {
                if kind.path() == "dust" {
                    field(value, "color", true, |value| color(value, 3, false))?;
                } else {
                    field(value, "from_color", true, |value| color(value, 3, false))?;
                    field(value, "to_color", true, |value| color(value, 3, false))?;
                }
                field(value, "scale", true, |value| {
                    const MIN_SCALE: f32 = 0.01;
                    const MAX_SCALE: f32 = 4.0;
                    if (MIN_SCALE..=MAX_SCALE).contains(&float(value)?) {
                        Ok(())
                    } else {
                        Err("Particle scale is outside its range".to_owned())
                    }
                })
            }
            "effect" | "instant_effect" => {
                field(value, "color", false, |value| color(value, 3, false))?;
                field(value, "power", false, |value| float(value).map(|_| ()))
            }
            "entity_effect" | "tinted_leaves" | "flash" => {
                field(value, "color", true, |value| color(value, 4, false))
            }
            "item" => field(value, "item", true, Self::item_template),
            "sculk_charge" => field(value, "roll", true, |value| float(value).map(|_| ())),
            "shriek" => field(value, "delay", true, |value| integer(value).map(|_| ())),
            "current_down" => field(value, "radius", true, |value| {
                if float(value)? >= 0.0 {
                    Ok(())
                } else {
                    Err("Expected a nonnegative particle radius".to_owned())
                }
            }),
            "bubble_column_up" => field(value, "pop_chance", false, unit_float),
            "trail" => {
                field(value, "target", true, |value| vector(value, 3, double))?;
                field(value, "color", true, |value| color(value, 3, false))?;
                field(value, "duration", true, positive_integer)
            }
            "vibration" => {
                field(value, "destination", true, |value| {
                    record(value)?;
                    let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
                    if kind.to_string() != "minecraft:block" {
                        return Err(
                            "Vibration destination must be a block position source".to_owned()
                        );
                    }
                    field(value, "pos", true, |value| {
                        vector(value, 3, |value| integer(value).map(|_| ()))
                    })
                })?;
                field(value, "arrival_in_ticks", true, |value| {
                    integer(value).map(|_| ())
                })
            }
            _ => Ok(()),
        }
    }

    fn block_state(&self, value: &mut Value) -> DecodeResult {
        if value.is_string() {
            return self.reference("minecraft:block", value);
        }
        record(value)?;
        let id = identifier(value.get_mut("id").ok_or("Missing field id")?)?;
        let block =
            pumpkin_data::Block::from_registry_key(&id.to_string()).ok_or("Unknown block")?;
        if block.property_slots.is_empty() {
            return Ok(());
        }
        if let Some(properties) = value.get_mut("properties").and_then(Value::as_object_mut) {
            let mut state = block.default_state.id;
            for slot in block.property_slots {
                let name = slot.key.to_str();
                let property = properties
                    .get(name)
                    .and_then(Value::as_str)
                    .and_then(|value| block.parse_property(name, value).ok());
                if let Some(property) = property {
                    state = block
                        .with_property(state, property)
                        .ok_or("Invalid block property state")?;
                } else {
                    tracing::error!(
                        "Invalid or missing block property {name} for {id}; using its default"
                    );
                }
            }
            for property in block.property_values(state) {
                properties.insert(
                    property.key().to_str().to_owned(),
                    Value::String(property.value_str().to_owned()),
                );
            }
        }
        Ok(())
    }

    fn mob_spawn_settings(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "spawns_by_category", true, |value| {
            for (category, entries) in record(value)? {
                choice(
                    &Value::String(category.clone()),
                    &[
                        "monster",
                        "creature",
                        "ambient",
                        "axolotls",
                        "underground_water_creature",
                        "water_creature",
                        "water_ambient",
                        "misc",
                    ],
                )?;
                let entries = entries
                    .as_array_mut()
                    .ok_or("Expected weighted spawn entries")?;
                let mut total = 0i64;
                entries.retain_mut(|entry| {
                    // This particular codec promotes a partial list and logs rejected entries.
                    let result: Result<i32, String> = (|| {
                        record(entry)?;
                        let mut weight = 0;
                        field(entry, "weight", true, |value| {
                            nonnegative_integer(value)?;
                            weight = integer(value)?;
                            Ok(())
                        })?;
                        field(entry, "type", true, |value| {
                            self.reference("minecraft:entity_type", value)?;
                            let id = identifier(value)?;
                            let entity =
                                pumpkin_data::entity::EntityType::from_name(&id.to_string())
                                    .ok_or("Unknown entity type")?;
                            if entity.category == &pumpkin_data::entity::MobCategory::MISC {
                                *value = Value::String(
                                    Identifier::vanilla_static(
                                        pumpkin_data::entity::EntityType::PIG.resource_name,
                                    )
                                    .to_string(),
                                );
                            }
                            Ok(())
                        })?;
                        field(entry, "count", true, int_provider)?;
                        Ok(weight)
                    })();
                    match result {
                        Ok(weight) => {
                            total += i64::from(weight);
                            true
                        }
                        Err(error) => {
                            tracing::error!("Spawn data: {error}");
                            false
                        }
                    }
                });
                if total > i64::from(i32::MAX) {
                    return Err("Spawn weight sum exceeds the integer range".to_owned());
                }
            }
            Ok(())
        })?;
        field(value, "spawn_costs", true, |value| {
            for (name, value) in record(value)? {
                self.reference("minecraft:entity_type", &mut Value::String(name.clone()))?;
                record(value)?;
                field(value, "energy_budget", true, double)?;
                field(value, "charge", true, double)?;
            }
            Ok(())
        })
    }

    fn provider_range(&self, value: &mut Value, integral: bool) -> DecodeResult {
        // IntRangePredicate and FloatRangePredicate try a provider before their range record.
        if !value.is_object() || value.get("type").is_some() {
            self.number_provider(value, integral)
        } else {
            record(value)?;
            fields(value, &["min", "max"], |value| {
                self.number_provider(value, integral)
            })
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep codec variants together for source review"
    )]
    fn number_provider(&self, value: &mut Value, integral: bool) -> DecodeResult {
        let registry = if integral {
            "minecraft:context_int_provider"
        } else {
            "minecraft:context_float_provider"
        };
        if value.is_string() {
            return self.reference(registry, value);
        }
        if value.is_number() {
            return if integral {
                integer(value).map(|_| ())
            } else {
                float(value).map(|_| ())
            };
        }
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            &format!("{registry}_type"),
            &mut Value::String(kind.to_string()),
        )?;
        match kind.path() {
            "constant" => field(value, "value", true, |value| {
                if integral {
                    integer(value).map(|_| ())
                } else {
                    float(value).map(|_| ())
                }
            }),
            "abs" | "negate" | "ceil" | "cos" | "floor" | "round" | "sin" | "sqrt" | "truncate" => {
                field(value, "input", true, |value| {
                    self.number_provider(value, integral)
                })
            }
            "from_float" | "from_int" => field(value, "input", true, |value| {
                self.number_provider(value, !integral)
            }),
            "avg" | "max" | "min" | "mul" | "add" | "length" => {
                field(value, "inputs", true, |value| {
                    self.inline_set(registry, value, |value| {
                        self.number_provider(value, integral)
                    })
                })
            }
            "sub" | "div" | "floor_div" | "mod" | "floor_mod" => {
                field(value, "left", true, |value| {
                    self.number_provider(value, integral)
                })?;
                field(value, "right", true, |value| {
                    self.number_provider(value, integral)
                })
            }
            "pow" => {
                field(value, "base", true, |value| {
                    self.number_provider(value, integral)
                })?;
                field(value, "exponent", true, |value| {
                    self.number_provider(value, integral)
                })
            }
            "uniform" => {
                field(value, "min", true, |value| {
                    self.number_provider(value, integral)
                })?;
                field(value, "max", true, |value| {
                    self.number_provider(value, integral)
                })
            }
            "binomial" => {
                field(value, "n", true, |value| self.number_provider(value, true))?;
                field(value, "p", true, |value| self.number_provider(value, false))
            }
            "conditional" => {
                field(value, "condition", true, |value| self.predicate(value))?;
                field(value, "on_true", true, |value| {
                    self.number_provider(value, integral)
                })?;
                field(value, "on_false", false, |value| {
                    self.number_provider(value, integral)
                })
            }
            "number_dispatcher" => {
                field(value, "cases", true, |value| {
                    list(value, |value| {
                        record(value)?;
                        field(value, "condition", true, |value| self.predicate(value))?;
                        field(value, "value", true, |value| {
                            self.number_provider(value, integral)
                        })
                    })
                })?;
                field(value, "default", false, |value| {
                    self.number_provider(value, integral)
                })
            }
            "weighted_list" => {
                field(value, "distribution", true, |value| {
                    let mut total = 0i64;
                    for entry in value.as_array_mut().ok_or("Expected a weighted list")? {
                        record(entry)?;
                        field(entry, "weight", true, |weight| {
                            let weight = integer(weight)?;
                            if weight < 0 {
                                return Err("Expected a nonnegative weight".to_owned());
                            }
                            total += i64::from(weight);
                            Ok(())
                        })?;
                        field(entry, "data", true, |value| {
                            self.number_provider(value, integral)
                        })?;
                    }
                    if total == 0 || total > i64::from(i32::MAX) {
                        Err("Weighted list must have positive total weight within the integer range".to_owned())
                    } else {
                        Ok(())
                    }
                })
            }
            "storage" => {
                field(value, "storage", true, |value| {
                    identifier(value).map(|_| ())
                })?;
                field(value, "path", true, nbt_path)?;
                field(value, "fallback", false, |value| {
                    self.number_provider(value, integral)
                })
            }
            "score" => {
                field(value, "target", true, scoreboard_name_provider)?;
                field(value, "score", true, string)?;
                field(value, "fallback", false, |value| {
                    self.number_provider(value, integral)
                })
            }
            "enchantment_level" => field(value, "amount", true, level_based_value),
            "environment_attribute" => field(value, "attribute", true, |value| {
                use pumpkin_data::environment_attribute::{
                    EnvironmentAttribute, EnvironmentAttributeType,
                };
                let id = identifier(value)?;
                let attribute = EnvironmentAttribute::from_name(&id.to_string())
                    .ok_or("Unknown environment attribute")?;
                match (integral, attribute.attribute_type()) {
                    (_, EnvironmentAttributeType::Integer)
                    | (
                        false,
                        EnvironmentAttributeType::Float | EnvironmentAttributeType::AngleDegrees,
                    ) => Ok(()),
                    _ => {
                        Err("Environment attribute has no requested numeric conversion".to_owned())
                    }
                }
            }),
            _ => Err(format!("Unknown number provider {kind}")),
        }
    }

    pub(super) const fn tags(&self) -> &BTreeMap<(String, Identifier), Vec<Identifier>> {
        &self.tags
    }

    pub(super) fn replace_entries(&mut self, registry: String, entries: BTreeSet<Identifier>) {
        self.entries.insert(registry, entries);
    }

    pub(super) const fn entries(&self) -> &BTreeMap<String, BTreeSet<Identifier>> {
        &self.entries
    }

    pub fn contains(&self, registry: &str, id: &Identifier) -> bool {
        self.entries
            .get(registry)
            .is_some_and(|entries| entries.contains(id))
    }

    pub fn insert(&mut self, registry: &str, id: Identifier) {
        if self.builtin_registries.contains(registry) {
            return;
        }
        self.entries
            .entry(registry.to_owned())
            .or_default()
            .insert(id);
    }

    fn reference(&self, registry: &str, value: &mut Value) -> DecodeResult {
        let id = identifier(value)?;
        if self
            .entries
            .get(registry)
            .is_some_and(|entries| entries.contains(&id))
        {
            if matches!(
                registry,
                "minecraft:predicate"
                    | "minecraft:loot_table"
                    | "minecraft:recipe"
                    | "minecraft:context_int_provider"
                    | "minecraft:context_float_provider"
                    | "minecraft:item_modifier"
                    | "minecraft:slot_source"
            ) {
                self.references
                    .borrow_mut()
                    .insert((registry.to_owned(), id));
            }
            Ok(())
        } else {
            Err(format!("Unknown {registry} entry {id}"))
        }
    }

    pub fn take_references(&self) -> BTreeSet<(String, Identifier)> {
        std::mem::take(&mut *self.references.borrow_mut())
    }

    fn holder_set(&self, registry: &str, value: &mut Value) -> DecodeResult {
        if let Some(tag) = value.as_str().and_then(|value| value.strip_prefix('#')) {
            let tag = Identifier::parse(tag).map_err(|error| error.to_string())?;
            *value = Value::String(format!("#{tag}"));
            let entries = self
                .tags
                .get(&(registry.to_owned(), tag.clone()))
                .ok_or_else(|| format!("Unknown {registry} tag #{tag}"))?;
            for id in entries {
                self.reference(registry, &mut Value::String(id.to_string()))?;
            }
            *value = Value::Array(
                entries
                    .iter()
                    .map(|id| Value::String(id.to_string()))
                    .collect(),
            );
            return Ok(());
        }
        if value.is_array() {
            list(value, |entry| self.reference(registry, entry))
        } else {
            self.reference(registry, value)
        }
    }

    fn item(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "items", false, |value| {
            self.holder_set("minecraft:item", value)
        })?;
        field(value, "count", false, integer_bounds)?;
        self.component_matchers(value)
    }

    fn location(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "position", false, |position| {
            record(position)?;
            fields(position, &["x", "y", "z"], double_bounds)
        })?;
        field(value, "biomes", false, |value| {
            self.holder_set("minecraft:worldgen/biome", value)
        })?;
        field(value, "structures", false, |value| {
            self.holder_set("minecraft:worldgen/structure", value)
        })?;
        field(value, "dimension", false, |value| {
            identifier(value).map(|_| ())
        })?;
        fields(value, &["smokey", "can_see_sky"], boolean)?;
        field(value, "light", false, |value| {
            record(value)?;
            field(value, "light", false, integer_bounds)
        })?;
        field(value, "block", false, |value| self.block(value))?;
        field(value, "fluid", false, |value| {
            record(value)?;
            field(value, "fluids", false, |value| {
                self.holder_set("minecraft:fluid", value)
            })?;
            field(value, "state", false, state_properties)
        })
    }

    fn block(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "blocks", false, |value| {
            self.holder_set("minecraft:block", value)
        })?;
        field(value, "state", false, state_properties)?;
        field(value, "nbt", false, nbt)?;
        self.component_matchers(value)
    }

    fn damage(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        fields(value, &["dealt", "taken"], double_bounds)?;
        field(value, "source_entity", false, |value| self.entity(value))?;
        field(value, "blocked", false, boolean)?;
        field(value, "type", false, |value| self.damage_source(value))
    }

    fn damage_source(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "tags", false, |value| {
            list(value, |tag| {
                record(tag)?;
                field(tag, "id", true, |value| {
                    self.holder_set("minecraft:damage_type", value)
                })?;
                field(tag, "expected", true, boolean)
            })
        })?;
        for name in ["direct_entity", "source_entity"] {
            field(value, name, false, |value| self.entity(value))?;
        }
        field(value, "is_direct", false, boolean)
    }

    fn effects(&self, value: &mut Value) -> DecodeResult {
        for (name, value) in record(value)? {
            self.reference("minecraft:mob_effect", &mut Value::String(name.clone()))?;
            record(value).map_err(|error| format!("{name}: {error}"))?;
            fields(value, &["amplifier", "duration"], integer_bounds)?;
            fields(value, &["ambient", "visible"], boolean)?;
        }
        canonical_identifier_keys(value)
    }

    fn entity(&self, value: &mut Value) -> DecodeResult {
        for (name, value) in record(value)? {
            let id = Identifier::parse(name).map_err(|error| error.to_string())?;
            if id.namespace() != "minecraft" {
                return Err(format!("Unknown entity predicate {id}"));
            }
            let result = match id.path() {
                "entity_type" => self.holder_set("minecraft:entity_type", value),
                "location" | "stepping_on" | "movement_affected_by" => self.location(value),
                "distance" => distance(value),
                "movement" => {
                    record(value)?;
                    fields(
                        value,
                        &[
                            "x",
                            "y",
                            "z",
                            "speed",
                            "horizontal_speed",
                            "vertical_speed",
                            "fall_distance",
                        ],
                        double_bounds,
                    )
                }
                "effects" => self.effects(value),
                "nbt" => nbt(value),
                "flags" => {
                    record(value)?;
                    fields(
                        value,
                        &[
                            "is_on_ground",
                            "is_on_fire",
                            "is_sneaking",
                            "is_sprinting",
                            "is_swimming",
                            "is_fall_flying",
                            "is_in_water",
                            "is_baby",
                        ],
                        boolean,
                    )
                }
                "equipment" => {
                    record(value)?;
                    fields(
                        value,
                        &[
                            "head", "chest", "legs", "feet", "body", "saddle", "mainhand",
                            "offhand",
                        ],
                        |value| self.item(value),
                    )
                }
                "periodic_tick" => positive_integer(value),
                "vehicle" | "passenger" | "targeted_entity" => self.entity(value),
                "team" => string(value),
                "slots" => self.slots(value),
                "components" => self.components(value),
                "predicates" => self.component_predicates(value),
                "entity_tags" => {
                    record(value)?;
                    fields(value, &["any_of", "all_of", "none_of"], |value| {
                        list(value, string)
                    })
                }
                "type_specific/lightning" => {
                    record(value)?;
                    field(value, "blocks_set_on_fire", false, integer_bounds)?;
                    field(value, "entity_struck", false, |value| self.entity(value))
                }
                "type_specific/fishing_hook" => {
                    record(value)?;
                    field(value, "in_open_water", false, boolean)
                }
                "type_specific/player" => self.player(value),
                "type_specific/cube_mob" => {
                    record(value)?;
                    field(value, "size", false, integer_bounds)
                }
                "type_specific/raider" => {
                    record(value)?;
                    fields(value, &["has_raid", "is_captain"], boolean)
                }
                "type_specific/sheep" => {
                    record(value)?;
                    field(value, "sheared", false, boolean)
                }
                _ => Err(format!("Unknown entity predicate {id}")),
            };
            result.map_err(|error| format!("{name}: {error}"))?;
        }
        canonical_identifier_keys(value)
    }

    fn player(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "level", false, integer_bounds)?;
        field(value, "food", false, |value| {
            record(value)?;
            field(value, "level", false, integer_bounds)?;
            field(value, "saturation", false, double_bounds)
        })?;
        field(value, "gamemode", false, |value| {
            list(value, |value| {
                choice(value, &["survival", "creative", "adventure", "spectator"])
            })
        })?;
        field(value, "stats", false, |value| {
            list(value, |value| self.statistic(value))
        })?;
        field(value, "recipes", false, |value| {
            canonical_identifier_keys(value)?;
            for (name, value) in record(value)? {
                Identifier::parse(name).map_err(|error| error.to_string())?;
                boolean(value)?;
            }
            Ok(())
        })?;
        field(value, "advancements", false, |value| {
            canonical_identifier_keys(value)?;
            for (name, value) in record(value)? {
                Identifier::parse(name).map_err(|error| error.to_string())?;
                if !value.is_boolean() {
                    for value in record(value)?.values_mut() {
                        boolean(value)?;
                    }
                }
            }
            Ok(())
        })?;
        field(value, "looking_at", false, |value| self.entity(value))?;
        field(value, "input", false, |value| {
            record(value)?;
            fields(
                value,
                &[
                    "forward", "backward", "left", "right", "jump", "sneak", "sprint",
                ],
                boolean,
            )
        })
    }

    fn component_matchers(&self, value: &mut Value) -> DecodeResult {
        field(value, "components", false, |value| self.components(value))?;
        field(value, "predicates", false, |value| {
            self.component_predicates(value)
        })
    }

    fn components(&self, value: &mut Value) -> DecodeResult {
        let components = record(value)?;
        for name in components.keys() {
            self.reference(
                "minecraft:data_component_type",
                &mut Value::String(name.clone()),
            )?;
        }
        pumpkin_data::advancement_definition::ItemStackTemplate::Stack {
            id: Identifier::parse("minecraft:stone").map_err(|error| error.to_string())?,
            count: 1,
            components: components
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        }
        .to_item_stack()
        .map(|_| ())
    }

    fn slots(&self, value: &mut Value) -> DecodeResult {
        for (name, value) in record(value)? {
            if pumpkin_data::slot_ranges::get_slot_range(name).is_none() {
                return Err(format!("Unknown slot range {name}"));
            }
            self.item(value)
                .map_err(|error| format!("{name}: {error}"))?;
        }
        Ok(())
    }

    fn statistic(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        let registry = match kind.to_string().as_str() {
            "minecraft:mined" => "minecraft:block",
            "minecraft:crafted"
            | "minecraft:used"
            | "minecraft:broken"
            | "minecraft:picked_up"
            | "minecraft:dropped" => "minecraft:item",
            "minecraft:killed" | "minecraft:killed_by" => "minecraft:entity_type",
            "minecraft:custom" => "minecraft:custom_stat",
            _ => return Err(format!("Unknown statistic type {kind}")),
        };
        field(value, "stat", true, |value| self.reference(registry, value))?;
        field(value, "value", false, integer_bounds)
    }

    fn potions(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "potions", false, |value| {
            self.holder_set("minecraft:potion", value)
        })?;
        field(value, "effects", false, |value| {
            collection(value, |value| self.effects(value))
        })
    }

    fn component_predicates(&self, value: &mut Value) -> DecodeResult {
        for (name, value) in record(value)? {
            let id = Identifier::parse(name).map_err(|error| error.to_string())?;
            let result = if id.namespace() == "minecraft" {
                match id.path() {
                    "damage" => {
                        record(value)?;
                        fields(value, &["durability", "damage"], integer_bounds)
                    }
                    "enchantments" | "stored_enchantments" => list(value, |value| {
                        record(value)?;
                        field(value, "enchantments", false, |value| {
                            self.holder_set("minecraft:enchantment", value)
                        })?;
                        field(value, "levels", false, integer_bounds)
                    }),
                    "potion_contents" => self.potions(value),
                    "custom_data" => nbt(value),
                    "container" | "bundle_contents" => {
                        record(value)?;
                        field(value, "items", false, |value| {
                            collection(value, |value| self.item(value))
                        })
                    }
                    "firework_explosion" => firework_explosion(value),
                    "fireworks" => {
                        record(value)?;
                        field(value, "explosions", false, |value| {
                            collection(value, firework_explosion)
                        })?;
                        field(value, "flight_duration", false, integer_bounds)
                    }
                    "writable_book_content" => {
                        record(value)?;
                        field(value, "pages", false, |value| collection(value, string))
                    }
                    "written_book_content" => {
                        record(value)?;
                        field(value, "pages", false, |value| {
                            collection(value, |value| {
                                serde_json::from_value::<pumpkin_util::text::TextComponent>(
                                    value.clone(),
                                )
                                .map(|_| ())
                                .map_err(|error| error.to_string())
                            })
                        })?;
                        fields(value, &["author", "title"], string)?;
                        field(value, "generation", false, integer_bounds)?;
                        field(value, "resolved", false, boolean)
                    }
                    "attribute_modifiers" => {
                        record(value)?;
                        field(value, "modifiers", false, |value| {
                            collection(value, |value| self.attribute_modifier(value))
                        })
                    }
                    "trim" => {
                        record(value)?;
                        field(value, "material", false, |value| {
                            self.holder_set("minecraft:trim_material", value)
                        })?;
                        field(value, "pattern", false, |value| {
                            self.holder_set("minecraft:trim_pattern", value)
                        })
                    }
                    "jukebox_playable" => {
                        record(value)?;
                        field(value, "song", false, |value| {
                            self.holder_set("minecraft:jukebox_song", value)
                        })
                    }
                    "villager/variant" => self.holder_set("minecraft:villager_type", value),
                    _ => self.any_component_predicate(name, value),
                }
            } else {
                self.any_component_predicate(name, value)
            };
            result.map_err(|error| format!("{name}: {error}"))?;
        }
        canonical_identifier_keys(value)
    }

    fn any_component_predicate(&self, name: &str, value: &mut Value) -> DecodeResult {
        self.reference(
            "minecraft:data_component_type",
            &mut Value::String(name.to_owned()),
        )?;
        // DataComponentPredicate.AnyValueType uses MapCodec.unitCodec.
        record(value).map(|_| ())
    }

    fn attribute_modifier(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "attribute", false, |value| {
            self.holder_set("minecraft:attribute", value)
        })?;
        field(value, "id", false, |value| identifier(value).map(|_| ()))?;
        field(value, "amount", false, double_bounds)?;
        field(value, "operation", false, |value| {
            pumpkin_data::data_component_impl::Operation::from_name(
                value.as_str().ok_or("Expected an operation name")?,
            )
            .map(|_| ())
            .ok_or_else(|| "Unknown attribute operation".to_owned())
        })?;
        field(value, "slot", false, |value| {
            pumpkin_data::data_component_impl::slot_from_name(
                value.as_str().ok_or("Expected a slot group")?,
            )
            .map(|_| ())
            .ok_or_else(|| "Unknown equipment slot group".to_owned())
        })
    }
}

fn record(value: &mut Value) -> Result<&mut Map<String, Value>, String> {
    value
        .as_object_mut()
        .ok_or_else(|| "Expected an object".to_owned())
}

fn canonical_identifier_keys(value: &mut Value) -> DecodeResult {
    let mut canonical = Map::new();
    for (name, value) in std::mem::take(record(value)?) {
        let name = Identifier::parse(&name)
            .map_err(|error| error.to_string())?
            .to_string();
        if canonical.insert(name.clone(), value).is_some() {
            return Err(format!("Duplicate registry key {name}"));
        }
    }
    *value = Value::Object(canonical);
    Ok(())
}

fn field(
    value: &mut Value,
    name: &str,
    required: bool,
    decode: impl FnOnce(&mut Value) -> DecodeResult,
) -> DecodeResult {
    match record(value)?
        .get_mut(name)
        .filter(|value| !value.is_null())
    {
        Some(value) => decode(value).map_err(|error| format!("{name}: {error}")),
        None if required => Err(format!("Missing field {name}")),
        None => Ok(()),
    }
}

fn criterion_field<'a>(
    known: &mut BTreeSet<&'a str>,
    value: &mut Value,
    name: &'a str,
    required: bool,
    decode: impl FnOnce(&mut Value) -> DecodeResult,
) -> DecodeResult {
    known.insert(name);
    field(value, name, required, decode)
}

fn fields(
    value: &mut Value,
    names: &[&str],
    mut decode: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    for name in names {
        field(value, name, false, &mut decode)?;
    }
    Ok(())
}

fn list(value: &mut Value, mut decode: impl FnMut(&mut Value) -> DecodeResult) -> DecodeResult {
    for (index, entry) in value
        .as_array_mut()
        .ok_or("Expected a list")?
        .iter_mut()
        .enumerate()
    {
        decode(entry).map_err(|error| format!("[{index}]: {error}"))?;
    }
    Ok(())
}

fn identifier(value: &mut Value) -> Result<Identifier, String> {
    let id = Identifier::parse(value.as_str().ok_or("Expected a resource identifier")?)
        .map_err(|error| error.to_string())?;
    *value = Value::String(id.to_string());
    Ok(id)
}

fn string(value: &mut Value) -> DecodeResult {
    value
        .as_str()
        .map(|_| ())
        .ok_or_else(|| "Expected a string".to_owned())
}

fn boolean(value: &mut Value) -> DecodeResult {
    value
        .as_bool()
        .map(|_| ())
        .ok_or_else(|| "Expected a boolean".to_owned())
}

fn integer(value: &mut Value) -> Result<i32, String> {
    let integer =
        pumpkin_util::json::deserialize_java_int(&*value).map_err(|error| error.to_string())?;
    *value = Value::Number(integer.into());
    Ok(integer)
}

fn positive_integer(value: &mut Value) -> DecodeResult {
    if integer(value)? > 0 {
        Ok(())
    } else {
        Err("Expected a positive integer".to_owned())
    }
}

fn nonnegative_integer(value: &mut Value) -> DecodeResult {
    if integer(value)? >= 0 {
        Ok(())
    } else {
        Err("Expected a nonnegative integer".to_owned())
    }
}

fn component(value: &mut Value) -> DecodeResult {
    serde_json::from_value::<pumpkin_util::text::TextComponent>(value.clone())
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn double(value: &mut Value) -> DecodeResult {
    value
        .as_f64()
        .map(|_| ())
        .ok_or_else(|| "Expected a number".to_owned())
}

fn unit_float(value: &mut Value) -> DecodeResult {
    let number = float(value)?;
    if (0.0..=1.0).contains(&number) {
        Ok(())
    } else {
        Err("Expected a number between 0 and 1".to_owned())
    }
}

fn color(value: &mut Value, components: usize, allow_string: bool) -> DecodeResult {
    if allow_string && let Some(color) = value.as_str() {
        let digits = if components == 3 { 6 } else { 8 };
        return if color.strip_prefix('#').is_some_and(|color| {
            color.len() == digits && color.bytes().all(|byte| byte.is_ascii_hexdigit())
        }) {
            Ok(())
        } else {
            Err(format!("Expected a hexadecimal color with {digits} digits"))
        };
    }
    if value.is_number() {
        return integer(value).map(|_| ());
    }
    let values = value
        .as_array_mut()
        .ok_or("Expected a color integer or vector")?;
    if values.len() != components {
        return Err(format!("Expected {components} color components"));
    }
    for value in values {
        float(value)?;
    }
    Ok(())
}

fn vector(
    value: &mut Value,
    size: usize,
    mut element: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    let entries = value.as_array_mut().ok_or("Expected a vector")?;
    if entries.len() != size {
        return Err(format!("Expected a vector with {size} entries"));
    }
    for entry in entries {
        element(entry)?;
    }
    Ok(())
}

fn int_provider(value: &mut Value) -> DecodeResult {
    if value.is_number() {
        return integer(value).map(|_| ());
    }
    record(value)?;
    let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
    match kind.to_string().as_str() {
        "minecraft:constant" => field(value, "value", true, |value| integer(value).map(|_| ())),
        "minecraft:uniform"
        | "minecraft:biased_to_bottom"
        | "minecraft:very_biased_to_bottom"
        | "minecraft:clamped"
        | "minecraft:clamped_normal" => {
            if kind.path() == "clamped" {
                field(value, "source", true, int_provider)?;
            }
            if kind.path() == "clamped_normal" {
                field(value, "mean", true, |value| float(value).map(|_| ()))?;
                field(value, "deviation", true, |value| float(value).map(|_| ()))?;
            }
            let min = integer(
                value
                    .get_mut("min_inclusive")
                    .ok_or("Missing field min_inclusive")?,
            )?;
            let max = integer(
                value
                    .get_mut("max_inclusive")
                    .ok_or("Missing field max_inclusive")?,
            )?;
            if max < min {
                Err("Maximum must be at least minimum".to_owned())
            } else {
                Ok(())
            }
        }
        "minecraft:trapezoid" => {
            let min = integer(value.get_mut("min").ok_or("Missing field min")?)?;
            let max = integer(value.get_mut("max").ok_or("Missing field max")?)?;
            let plateau = integer(value.get_mut("plateau").ok_or("Missing field plateau")?)?;
            if max < min || plateau > max.wrapping_sub(min) {
                Err("Invalid trapezoid range or plateau".to_owned())
            } else {
                Ok(())
            }
        }
        "minecraft:weighted_list" => field(value, "distribution", true, |value| {
            let mut total = 0i64;
            for entry in value.as_array_mut().ok_or("Expected weighted entries")? {
                record(entry)?;
                field(entry, "weight", true, |value| {
                    nonnegative_integer(value)?;
                    total += i64::from(integer(value)?);
                    Ok(())
                })?;
                field(entry, "data", true, int_provider)?;
            }
            if total == 0 || total > i64::from(i32::MAX) {
                Err(
                    "Weighted list must have positive total weight within the integer range"
                        .to_owned(),
                )
            } else {
                Ok(())
            }
        }),
        _ => Err(format!("Unknown integer provider {kind}")),
    }
}

fn choice(value: &Value, choices: &[&str]) -> DecodeResult {
    let value = value.as_str().ok_or("Expected a string")?;
    if choices.contains(&value) {
        Ok(())
    } else {
        Err(format!("Unknown value {value}"))
    }
}

fn float(value: &mut Value) -> Result<f32, String> {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "Codec.FLOAT uses Number.floatValue"
    )]
    let number = value.as_f64().ok_or("Expected a number")? as f32;
    if let Some(number) = serde_json::Number::from_f64(f64::from(number)) {
        *value = Value::Number(number);
    }
    Ok(number)
}

fn holder_set_inline(
    value: &mut Value,
    mut holder: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    if let Some(tag) = value.as_str().and_then(|value| value.strip_prefix('#')) {
        let tag = Identifier::parse(tag).map_err(|error| error.to_string())?;
        *value = Value::String(format!("#{tag}"));
        Ok(())
    } else if value.is_array() {
        list(value, holder)
    } else {
        holder(value)
    }
}

fn entity_target(value: &mut Value) -> DecodeResult {
    choice(
        value,
        &[
            "this",
            "attacker",
            "direct_attacker",
            "attacking_player",
            "target_entity",
            "interacting_entity",
        ],
    )
}

fn scoreboard_name_provider(value: &mut Value) -> DecodeResult {
    if value.is_string() {
        return entity_target(value);
    }
    record(value)?;
    let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
    match kind.to_string().as_str() {
        "minecraft:fixed" => field(value, "name", true, string),
        "minecraft:context" => field(value, "target", true, entity_target),
        _ => Err(format!("Unknown scoreboard name provider {kind}")),
    }
}

fn level_based_value(value: &mut Value) -> DecodeResult {
    if value.is_number() {
        return float(value).map(|_| ());
    }
    record(value)?;
    let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
    match kind.to_string().as_str() {
        "minecraft:clamped" => {
            field(value, "value", true, level_based_value)?;
            let min = float(value.get_mut("min").ok_or("Missing field min")?)?;
            let max = float(value.get_mut("max").ok_or("Missing field max")?)?;
            if max > min {
                Ok(())
            } else {
                Err("Maximum must be greater than minimum".to_owned())
            }
        }
        "minecraft:fraction" => {
            field(value, "numerator", true, level_based_value)?;
            field(value, "denominator", true, level_based_value)
        }
        "minecraft:levels_squared" => field(value, "added", true, |value| float(value).map(|_| ())),
        "minecraft:linear" => {
            field(value, "base", true, |value| float(value).map(|_| ()))?;
            field(value, "per_level_above_first", true, |value| {
                float(value).map(|_| ())
            })
        }
        "minecraft:exponent" => {
            field(value, "base", true, level_based_value)?;
            field(value, "power", true, level_based_value)
        }
        "minecraft:lookup" => {
            field(value, "values", true, |value| {
                list(value, |value| float(value).map(|_| ()))
            })?;
            field(value, "fallback", true, level_based_value)
        }
        _ => Err(format!("Unknown level-based value {kind}")),
    }
}

fn nbt_path(value: &mut Value) -> DecodeResult {
    use pumpkin_command::{ArgumentType, argument_types::nbt_path::NbtPathArgumentType};
    let mut reader = pumpkin_command::string_reader::StringReader::new(
        value.as_str().ok_or("Expected an NBT path")?,
    );
    <NbtPathArgumentType as ArgumentType<crate::command::context::command_source::CommandSource>>::parse(&NbtPathArgumentType, &mut reader)
        .map_err(|error| format!("{:?}", error.message))?;
    if reader.can_read_byte() {
        Err("Trailing NBT path input".to_owned())
    } else {
        Ok(())
    }
}

fn integer_bounds(value: &mut Value) -> DecodeResult {
    bounds(value, |value| integer(value).map(f64::from))
}

fn double_bounds(value: &mut Value) -> DecodeResult {
    bounds(value, |value| {
        value.as_f64().ok_or_else(|| "Expected a number".to_owned())
    })
}

fn bounds(
    value: &mut Value,
    mut number: impl FnMut(&mut Value) -> Result<f64, String>,
) -> DecodeResult {
    if value.is_number() {
        number(value)?;
    } else {
        record(value)?;
        let mut min = None;
        let mut max = None;
        field(value, "min", false, |value| {
            min = Some(number(value)?);
            Ok(())
        })?;
        field(value, "max", false, |value| {
            max = Some(number(value)?);
            Ok(())
        })?;
        if min.zip(max).is_some_and(|(min, max)| min > max) {
            return Err("Swapped bounds".to_owned());
        }
    }
    Ok(())
}

fn state_properties(value: &mut Value) -> DecodeResult {
    for (name, value) in record(value)? {
        if !value.is_string() {
            record(value).map_err(|error| format!("{name}: {error}"))?;
            fields(value, &["min", "max"], string)?;
        }
    }
    Ok(())
}

fn distance(value: &mut Value) -> DecodeResult {
    record(value)?;
    fields(
        value,
        &["x", "y", "z", "horizontal", "absolute"],
        double_bounds,
    )
}

fn collection(
    value: &mut Value,
    mut element: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    record(value)?;
    field(value, "contains", false, |value| list(value, &mut element))?;
    field(value, "count", false, |value| {
        list(value, |value| {
            record(value)?;
            field(value, "test", true, &mut element)?;
            field(value, "count", true, integer_bounds)
        })
    })?;
    field(value, "size", false, integer_bounds)
}

fn firework_explosion(value: &mut Value) -> DecodeResult {
    record(value)?;
    field(value, "shape", false, |value| {
        pumpkin_data::data_component_impl::FireworkExplosionShape::from_name(
            value.as_str().ok_or("Expected a firework shape")?,
        )
        .map(|_| ())
        .ok_or_else(|| "Unknown firework shape".to_owned())
    })?;
    fields(value, &["has_twinkle", "has_trail"], boolean)
}

fn nbt(value: &mut Value) -> DecodeResult {
    if let Some(value) = value.as_str() {
        let mut reader = pumpkin_command::string_reader::StringReader::new(value);
        let tag = pumpkin_command::snbt::SnbtParser::parse_for_commands(&mut reader)
            .map_err(|error| format!("{:?}", error.message))?;
        reader.skip_whitespace();
        if !matches!(tag, pumpkin_nbt::tag::NbtTag::Compound(_)) || reader.can_read_byte() {
            return Err("Expected a complete compound SNBT tag".to_owned());
        }
        Ok(())
    } else {
        record(value).map(|_| ())
    }
}

impl DefinitionCodecContext {
    #[expect(
        clippy::too_many_lines,
        reason = "Keep codec variants together for source review"
    )]
    pub fn criterion(&self, trigger: &Identifier, value: &mut Value) -> DecodeResult {
        record(value)?;
        let mut known = BTreeSet::new();
        let result = match trigger.to_string().as_str() {
            "minecraft:impossible" => Ok(()),
            "minecraft:player_killed_entity"
            | "minecraft:entity_killed_player"
            | "minecraft:kill_mob_near_sculk_catalyst" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "entity", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "killing_blow", false, |value| {
                    self.damage_source(value)
                })?;
                Ok(())
            }
            "minecraft:enter_block" | "minecraft:slide_down_block" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "blocks", false, |value| {
                    self.holder_set("minecraft:block", value)
                })?;
                criterion_field(&mut known, value, "state", false, state_properties)?;
                Ok(())
            }
            "minecraft:inventory_changed" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "slots", false, |value| {
                    record(value)?;
                    fields(value, &["occupied", "full", "empty"], integer_bounds)
                })?;
                criterion_field(&mut known, value, "items", false, |value| {
                    list(value, |value| self.item(value))
                })?;
                Ok(())
            }
            "minecraft:recipe_unlocked" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "recipes", true, |value| {
                    self.recipes(value)
                })?;
                Ok(())
            }
            "minecraft:player_hurt_entity" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "damage", false, |value| {
                    self.damage(value)
                })?;
                criterion_field(&mut known, value, "entity", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:entity_hurt_player" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "damage", false, |value| {
                    self.damage(value)
                })?;
                Ok(())
            }
            "minecraft:enchanted_item" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                criterion_field(&mut known, value, "levels", false, integer_bounds)?;
                Ok(())
            }
            "minecraft:filled_bucket"
            | "minecraft:consume_item"
            | "minecraft:used_totem"
            | "minecraft:shot_crossbow"
            | "minecraft:using_item" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                Ok(())
            }
            "minecraft:brewed_potion" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "potion", false, |value| {
                    self.potions(value)
                })?;
                Ok(())
            }
            "minecraft:construct_beacon" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "level", false, integer_bounds)?;
                Ok(())
            }
            "minecraft:used_ender_eye" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "distance", false, double_bounds)?;
                Ok(())
            }
            "minecraft:summoned_entity" | "minecraft:tame_animal" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "entity", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:bred_animals" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "parent", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "partner", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "child", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:location"
            | "minecraft:slept_in_bed"
            | "minecraft:tick"
            | "minecraft:hero_of_the_village"
            | "minecraft:voluntary_exile"
            | "minecraft:started_riding"
            | "minecraft:avoid_vibration" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:cured_zombie_villager" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "zombie", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "villager", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:villager_trade" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "villager", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                Ok(())
            }
            "minecraft:item_durability_changed" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                criterion_field(&mut known, value, "durability", false, integer_bounds)?;
                criterion_field(&mut known, value, "delta", false, integer_bounds)?;
                Ok(())
            }
            "minecraft:levitation" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "distance", false, distance)?;
                criterion_field(&mut known, value, "duration", false, integer_bounds)?;
                Ok(())
            }
            "minecraft:changed_dimension" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "from", false, |value| {
                    identifier(value).map(|_| ())
                })?;
                criterion_field(&mut known, value, "to", false, |value| {
                    identifier(value).map(|_| ())
                })?;
                Ok(())
            }
            "minecraft:placed_block"
            | "minecraft:item_used_on_block"
            | "minecraft:default_block_use"
            | "minecraft:any_block_use"
            | "minecraft:allay_drop_item_on_block" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "location", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:effects_changed" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "effects", false, |value| {
                    self.effects(value)
                })?;
                criterion_field(&mut known, value, "source", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:nether_travel"
            | "minecraft:fall_from_height"
            | "minecraft:ride_entity_in_lava" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "start_position", false, |value| {
                    self.location(value)
                })?;
                criterion_field(&mut known, value, "distance", false, distance)?;
                Ok(())
            }
            "minecraft:fishing_rod_hooked" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "rod", false, |value| self.item(value))?;
                criterion_field(&mut known, value, "entity", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                Ok(())
            }
            "minecraft:channeled_lightning" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "victims", false, |value| {
                    list(value, |value| self.predicate(value))
                })?;
                Ok(())
            }
            "minecraft:spear_mobs" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "count", false, positive_integer)?;
                Ok(())
            }
            "minecraft:killed_by_arrow" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "victims", false, |value| {
                    list(value, |value| self.predicate(value))
                })?;
                criterion_field(
                    &mut known,
                    value,
                    "unique_entity_types",
                    false,
                    integer_bounds,
                )?;
                criterion_field(&mut known, value, "fired_from_weapon", false, |value| {
                    self.item(value)
                })?;
                Ok(())
            }
            "minecraft:bee_nest_destroyed" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "blocks", false, |value| {
                    self.holder_set("minecraft:block", value)
                })?;
                criterion_field(&mut known, value, "state", false, state_properties)?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                criterion_field(&mut known, value, "num_bees_inside", false, integer_bounds)?;
                Ok(())
            }
            "minecraft:target_hit" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "signal_strength", false, integer_bounds)?;
                criterion_field(&mut known, value, "projectile", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:player_generates_container_loot" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "loot_tables", true, |value| {
                    self.loot_tables(value)
                })?;
                Ok(())
            }
            "minecraft:thrown_item_picked_up_by_entity"
            | "minecraft:thrown_item_picked_up_by_player"
            | "minecraft:player_interacted_with_entity"
            | "minecraft:player_sheared_equipment" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "item", false, |value| self.item(value))?;
                criterion_field(&mut known, value, "entity", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:lightning_strike" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "lightning", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "bystander", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            "minecraft:recipe_crafted" | "minecraft:crafter_recipe_crafted" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "recipes", true, |value| {
                    self.recipes(value)
                })?;
                criterion_field(&mut known, value, "ingredients", false, |value| {
                    list(value, |value| self.item(value))
                })?;
                Ok(())
            }
            "minecraft:fall_after_explosion" => {
                criterion_field(&mut known, value, "player", false, |value| {
                    self.predicate(value)
                })?;
                criterion_field(&mut known, value, "start_position", false, |value| {
                    self.location(value)
                })?;
                criterion_field(&mut known, value, "distance", false, distance)?;
                criterion_field(&mut known, value, "cause", false, |value| {
                    self.predicate(value)
                })?;
                Ok(())
            }
            _ => Err(format!("Unknown criterion trigger {trigger}")),
        };
        result?;
        record(value)?.retain(|name, value| known.contains(name.as_str()) && !value.is_null());
        Ok(())
    }
}

impl DefinitionCodecContext {
    fn recipes(&self, value: &mut Value) -> DecodeResult {
        self.inline_set("minecraft:recipe", value, |value| {
            if value.is_string() {
                self.reference("minecraft:recipe", value)
            } else {
                self.recipe(value)
            }
        })
    }

    fn ingredient(&self, value: &mut Value) -> DecodeResult {
        if value.as_array().is_some_and(Vec::is_empty) {
            return Err("Ingredient cannot be empty".to_owned());
        }
        self.holder_set("minecraft:item", value)?;
        let air = Identifier::vanilla_static("air");
        if value.as_str() == Some("minecraft:air")
            || value.as_array().is_some_and(|values| {
                values
                    .iter()
                    .any(|value| value.as_str() == Some(&air.to_string()))
            })
        {
            return Err("Air is not an ingredient".to_owned());
        }
        Ok(())
    }

    fn transmute_result(value: &mut Value) -> DecodeResult {
        if value.is_string() {
            return Self::item_template(value);
        }
        record(value)?;
        let mut template = value.clone();
        record(&mut template)?
            .entry("id")
            .or_insert_with(|| Value::String("minecraft:stone".to_owned()));
        Self::item_template(&mut template)
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep codec variants together for source review"
    )]
    fn recipe(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            "minecraft:recipe_serializer",
            &mut Value::String(kind.to_string()),
        )?;
        let kind = kind.path();
        if matches!(
            kind,
            "crafting_shaped"
                | "crafting_shapeless"
                | "crafting_dye"
                | "crafting_imbue"
                | "crafting_transmute"
                | "smelting"
                | "blasting"
                | "smoking"
                | "campfire_cooking"
                | "stonecutting"
                | "smithing_transform"
                | "smithing_trim"
        ) {
            field(value, "show_notification", false, boolean)?;
        }
        if matches!(
            kind,
            "crafting_shaped"
                | "crafting_shapeless"
                | "crafting_dye"
                | "crafting_imbue"
                | "crafting_transmute"
        ) {
            field(value, "category", false, |value| {
                choice(value, &["building", "redstone", "equipment", "misc"])
            })?;
            field(value, "group", false, string)?;
        }
        let ingredients: &[&str] = match kind {
            "crafting_shaped" => {
                field(value, "key", true, |value| {
                    for (key, ingredient) in record(value)? {
                        if key.encode_utf16().count() != 1 || key == " " {
                            return Err("Pattern keys must be one non-space character".to_owned());
                        }
                        self.ingredient(ingredient)?;
                    }
                    Ok(())
                })?;
                field(value, "pattern", true, |value| {
                    let rows = value.as_array().ok_or("Expected a pattern list")?;
                    if !(1..=3).contains(&rows.len()) {
                        return Err("Pattern must have 1 to 3 rows".to_owned());
                    }
                    let mut width = None;
                    for row in rows {
                        let row = row.as_str().ok_or("Expected a pattern string")?;
                        let size = row.encode_utf16().count();
                        if size > 3 || width.is_some_and(|width| width != size) {
                            return Err(
                                "Pattern rows must have equal width of at most 3".to_owned()
                            );
                        }
                        width = Some(size);
                    }
                    Ok(())
                })?;
                let symbols: BTreeSet<String> = value["pattern"]
                    .as_array()
                    .ok_or("Missing pattern")?
                    .iter()
                    .filter_map(Value::as_str)
                    .flat_map(str::chars)
                    .filter(|symbol| *symbol != ' ')
                    .map(|symbol| symbol.to_string())
                    .collect();
                let keys: BTreeSet<String> = value["key"]
                    .as_object()
                    .ok_or("Missing key")?
                    .keys()
                    .cloned()
                    .collect();
                if symbols.is_empty() || symbols != keys {
                    return Err("Pattern symbols and ingredient keys do not match".to_owned());
                }
                &[]
            }
            "crafting_shapeless" => {
                field(value, "ingredients", true, |value| {
                    let length = value.as_array().ok_or("Expected ingredients list")?.len();
                    if !(1..=9).contains(&length) {
                        return Err("Expected 1 to 9 ingredients".to_owned());
                    }
                    list(value, |value| self.ingredient(value))
                })?;
                &[]
            }
            "smelting" | "blasting" | "smoking" | "campfire_cooking" => {
                field(value, "category", false, |value| {
                    choice(value, &["food", "blocks", "misc"])
                })?;
                field(value, "group", false, string)?;
                field(value, "experience", false, |value| float(value).map(|_| ()))?;
                field(value, "cookingtime", true, |value| {
                    integer(value).map(|_| ())
                })?;
                &["ingredient"]
            }
            "stonecutting" => &["ingredient"],
            "smithing_transform" => {
                fields(value, &["template", "addition"], |value| {
                    self.ingredient(value)
                })?;
                &["base"]
            }
            "smithing_trim" => {
                field(value, "pattern", true, |value| {
                    self.reference("minecraft:trim_pattern", value)
                })?;
                &["template", "base", "addition"]
            }
            "brewing" => {
                for name in ["input", "reagent"] {
                    field(value, name, true, |value| {
                        record(value)?;
                        field(value, "item", true, |value| self.ingredient(value))?;
                        field(value, "potion_contents", false, |value| self.potions(value))
                    })?;
                }
                return field(value, "output", true, Self::item_template);
            }
            "crafting_decorated_pot" => &["back", "left", "right", "front"],
            "crafting_dye" | "crafting_special_firework_star_fade" => &["target", "dye"],
            "crafting_imbue" => &["source", "material"],
            "crafting_transmute" => {
                field(value, "material_count", false, |value| {
                    bounded_int_range(value, 1, 8)
                })?;
                field(value, "add_material_count_to_result", false, boolean)?;
                &["input", "material"]
            }
            "crafting_special_bookcloning" => {
                field(value, "allowed_generations", false, |value| {
                    bounded_int_range(value, 0, 2)
                })?;
                &["source", "material"]
            }
            "crafting_special_mapextending" => &["map", "material"],
            "crafting_special_firework_rocket" => &["shell", "fuel", "star"],
            "crafting_special_firework_star" => {
                field(value, "shapes", true, |value| {
                    for (shape, ingredient) in record(value)? {
                        choice(
                            &Value::String(shape.clone()),
                            &["small_ball", "large_ball", "star", "creeper", "burst"],
                        )?;
                        self.ingredient(ingredient)?;
                    }
                    Ok(())
                })?;
                &["trail", "twinkle", "fuel", "dye"]
            }
            "crafting_special_bannerduplicate" => &["banner"],
            "crafting_special_shielddecoration" => &["banner", "target"],
            "crafting_special_repairitem" => return Ok(()),
            _ => return Err(format!("Unknown recipe serializer {kind}")),
        };
        for name in ingredients {
            field(value, name, true, |value| self.ingredient(value))?;
        }
        if kind == "smithing_trim" {
            return Ok(());
        }
        field(value, "result", true, |value| {
            if matches!(kind, "crafting_transmute" | "crafting_special_mapextending") {
                Self::transmute_result(value)
            } else {
                Self::item_template(value)
            }
        })
    }
}

fn bounded_int_range(value: &mut Value, min: i32, max: i32) -> DecodeResult {
    integer_bounds(value)?;
    if value.is_number() {
        if !(min..=max).contains(&integer(value)?) {
            return Err("Range outside allowed bounds".to_owned());
        }
    } else {
        for name in ["min", "max"] {
            let endpoint = value
                .get_mut(name)
                .ok_or("Unbounded range is not allowed")?;
            if !(min..=max).contains(&integer(endpoint)?) {
                return Err("Range outside allowed bounds".to_owned());
            }
        }
    }
    Ok(())
}

impl DefinitionCodecContext {
    fn loot_tables(&self, value: &mut Value) -> DecodeResult {
        self.inline_set("minecraft:loot_table", value, |value| {
            if value.is_string() {
                self.reference("minecraft:loot_table", value)
            } else {
                self.loot_table(value)
            }
        })
    }

    fn loot_table(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        field(value, "random_sequence", false, |value| {
            identifier(value).map(|_| ())
        })?;
        field(value, "pools", false, |value| {
            list(value, |value| {
                record(value)?;
                field(value, "entries", true, |value| {
                    list(value, |value| self.loot_entry(value))
                })?;
                field(value, "rolls", true, |value| {
                    self.number_provider(value, true)
                })?;
                field(value, "bonus_rolls", false, |value| {
                    self.number_provider(value, false)
                })?;
                field(value, "condition", false, |value| self.predicate(value))?;
                field(value, "modifier", false, |value| self.loot_function(value))
            })
        })?;
        field(value, "modifier", false, |value| self.loot_function(value))
    }

    fn loot_entry(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            "minecraft:loot_pool_entry_type",
            &mut Value::String(kind.to_string()),
        )?;
        field(value, "condition", false, |value| self.predicate(value))?;
        field(value, "modifier", false, |value| self.loot_function(value))?;
        match kind.path() {
            "alternatives" | "group" | "sequence" => field(value, "children", false, |value| {
                list(value, |value| self.loot_entry(value))
            }),
            kind => {
                fields(value, &["weight", "quality"], |value| {
                    integer(value).map(|_| ())
                })?;
                match kind {
                    "empty" => Ok(()),
                    "item" => field(value, "name", true, Self::item_template),
                    "dynamic" => field(value, "name", true, |value| identifier(value).map(|_| ())),
                    "loot_table" => field(value, "value", true, |value| self.loot_tables(value)),
                    "tag" => {
                        field(value, "expand", false, boolean)?;
                        field(value, "items", true, |value| {
                            self.holder_set("minecraft:item", value)
                        })
                    }
                    "slots" => {
                        field(value, "expand", false, boolean)?;
                        field(value, "slot_source", true, |value| self.slot_source(value))
                    }
                    _ => Err(format!("Unknown loot entry {kind}")),
                }
            }
        }
    }

    fn loot_function(&self, value: &mut Value) -> DecodeResult {
        if value.is_string() {
            return self.reference("minecraft:item_modifier", value);
        }
        if value.is_array() {
            return self.loot_function_set(value);
        }
        self.typed_loot_function(value)
    }

    fn loot_function_set(&self, value: &mut Value) -> DecodeResult {
        self.inline_set("minecraft:item_modifier", value, |value| {
            if value.is_string() {
                self.reference("minecraft:item_modifier", value)
            } else {
                self.typed_loot_function(value)
            }
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "Keep codec variants together for source review"
    )]
    fn typed_loot_function(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            "minecraft:loot_function_type",
            &mut Value::String(kind.to_string()),
        )?;
        field(value, "condition", false, |value| self.predicate(value))?;
        match kind.path() {
            "discard" | "explosion_decay" => Ok(()),
            "set_count" | "set_damage" => {
                let integral = kind.path() == "set_count";
                field(
                    value,
                    if integral { "count" } else { "damage" },
                    true,
                    |value| self.number_provider(value, integral),
                )?;
                field(value, "add", false, boolean)
            }
            "set_item" => field(value, "item", true, Self::item_template),
            "enchant_with_levels" | "enchant_randomly" => {
                if kind.path() == "enchant_with_levels" {
                    field(value, "levels", true, |value| {
                        self.number_provider(value, true)
                    })?;
                } else {
                    field(value, "only_compatible", false, boolean)?;
                }
                field(value, "options", false, |value| {
                    self.holder_set("minecraft:enchantment", value)
                })?;
                field(value, "include_additional_cost_component", false, boolean)
            }
            "set_enchantments" => {
                field(value, "enchantments", false, |value| {
                    canonical_identifier_keys(value)?;
                    for (id, provider) in record(value)? {
                        self.reference("minecraft:enchantment", &mut Value::String(id.clone()))?;
                        self.number_provider(provider, true)?;
                    }
                    Ok(())
                })?;
                field(value, "add", false, boolean)
            }
            "set_custom_data" => field(value, "tag", true, nbt),
            "set_components" => field(value, "components", true, |value| {
                let mut template =
                    serde_json::json!({"id":"minecraft:stone", "components":value.clone()});
                Self::item_template(&mut template)
            }),
            "furnace_smelt" => field(value, "use_input_count", false, boolean),
            "enchanted_count_increase" => {
                field(value, "enchantment", true, |value| {
                    self.reference("minecraft:enchantment", value)
                })?;
                field(value, "count", true, |value| {
                    self.number_provider(value, false)
                })?;
                field(value, "limit", false, |value| integer(value).map(|_| ()))
            }
            "set_attributes" => {
                field(value, "replace", false, boolean)?;
                field(value, "modifiers", true, |value| {
                    list(value, |value| {
                        record(value)?;
                        field(value, "id", true, |value| identifier(value).map(|_| ()))?;
                        field(value, "attribute", true, |value| {
                            self.reference("minecraft:attribute", value)
                        })?;
                        field(value, "operation", true, |value| {
                            choice(
                                value,
                                &["add_value", "add_multiplied_base", "add_multiplied_total"],
                            )
                        })?;
                        field(value, "amount", true, |value| {
                            self.number_provider(value, false)
                        })?;
                        field(value, "slot", true, |value| {
                            if value.as_array().is_some_and(Vec::is_empty) {
                                return Err("Expected a nonempty slot list".to_owned());
                            }
                            if value.is_array() {
                                list(value, equipment_slot_group)
                            } else {
                                equipment_slot_group(value)
                            }
                        })
                    })
                })
            }
            "set_name" => {
                field(value, "name", false, component)?;
                field(value, "entity", false, entity_target)?;
                field(value, "target", false, |value| {
                    choice(value, &["custom_name", "item_name"])
                })
            }
            "exploration_map" => {
                field(value, "destination", true, |value| {
                    self.holder_set("minecraft:worldgen/structure", value)
                })?;
                field(value, "decoration", false, |value| {
                    self.reference("minecraft:map_decoration_type", value)
                })?;
                fields(value, &["zoom", "search_radius"], |value| {
                    integer(value).map(|_| ())
                })?;
                field(value, "skip_existing_chunks", false, boolean)
            }
            "set_stew_effect" => field(value, "effects", false, |value| {
                list(value, |value| {
                    record(value)?;
                    field(value, "type", true, |value| {
                        self.reference("minecraft:mob_effect", value)
                    })?;
                    field(value, "duration", true, |value| {
                        self.number_provider(value, false)
                    })
                })
            }),
            "copy_name" => field(value, "source", true, entity_or_block),
            "set_contents" | "modify_contents" => {
                field(value, "component", true, container_component)?;
                if kind.path() == "set_contents" {
                    field(value, "entries", true, |value| {
                        list(value, |value| self.loot_entry(value))
                    })
                } else {
                    field(value, "modifier", true, |value| self.loot_function(value))
                }
            }
            "filtered" => {
                field(value, "item_filter", true, |value| self.item(value))?;
                fields(value, &["on_pass", "on_fail"], |value| {
                    self.loot_function(value)
                })
            }
            "limit_count" => field(value, "limit", true, |value| {
                record(value)?;
                fields(value, &["min", "max"], |value| {
                    self.number_provider(value, true)
                })
            }),
            "apply_bonus" => {
                field(value, "enchantment", true, |value| {
                    self.reference("minecraft:enchantment", value)
                })?;
                let formula = identifier(value.get_mut("formula").ok_or("Missing field formula")?)?;
                match formula.to_string().as_str() {
                    "minecraft:ore_drops" => Ok(()),
                    "minecraft:uniform_bonus_count" => field(value, "parameters", true, |value| {
                        record(value)?;
                        field(value, "bonusMultiplier", true, |value| {
                            integer(value).map(|_| ())
                        })
                    }),
                    "minecraft:binomial_with_bonus_count" => {
                        field(value, "parameters", true, |value| {
                            record(value)?;
                            field(value, "extra", true, |value| integer(value).map(|_| ()))?;
                            field(value, "probability", true, |value| float(value).map(|_| ()))
                        })
                    }
                    _ => Err(format!("Unknown bonus formula {formula}")),
                }
            }
            "set_loot_table" => {
                field(value, "loot_table_id", true, |value| {
                    self.reference("minecraft:loot_table", value)
                })?;
                field(value, "seed", false, |value| {
                    if value.is_number() {
                        Ok(())
                    } else {
                        Err("Expected a number".to_owned())
                    }
                })
            }
            "set_lore" => {
                field(value, "lore", true, |value| {
                    sized_list(value, 256, component)
                })?;
                list_operation(value, 256)?;
                field(value, "entity", false, entity_target)
            }
            "fill_player_head" => field(value, "entity", true, entity_target),
            "copy_custom_data" => {
                field(value, "source", true, |value| {
                    if value.is_string() {
                        return entity_or_block(value);
                    }
                    record(value)?;
                    let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
                    match kind.to_string().as_str() {
                        "minecraft:context" => field(value, "target", true, entity_or_block),
                        "minecraft:storage" => {
                            field(value, "source", true, |value| identifier(value).map(|_| ()))
                        }
                        _ => Err(format!("Unknown NBT provider {kind}")),
                    }
                })?;
                field(value, "ops", true, |value| {
                    list(value, |value| {
                        record(value)?;
                        field(value, "source", true, nbt_path)?;
                        field(value, "target", true, nbt_path)?;
                        field(value, "op", true, |value| {
                            choice(value, &["replace", "append", "merge"])
                        })
                    })
                })
            }
            "copy_state" => {
                field(value, "block", true, |value| {
                    self.reference("minecraft:block", value)
                })?;
                field(value, "properties", true, |value| list(value, string))
            }
            "set_banner_pattern" => {
                field(value, "patterns", true, |value| {
                    Self::component_value("minecraft:banner_patterns", value)
                })?;
                field(value, "append", true, boolean)
            }
            "set_potion" => field(value, "id", true, |value| {
                self.reference("minecraft:potion", value)
            }),
            "set_random_dyes" | "set_ominous_bottle_amplifier" => field(
                value,
                if kind.path() == "set_random_dyes" {
                    "number_of_dyes"
                } else {
                    "amplifier"
                },
                true,
                |value| self.number_provider(value, true),
            ),
            "set_random_potion" => field(value, "options", false, |value| {
                self.holder_set("minecraft:potion", value)
            }),
            "set_instrument" => field(value, "options", true, |value| {
                self.holder_set("minecraft:instrument", value)
            }),
            "sequence" => field(value, "functions", true, |value| {
                self.loot_function_set(value)
            }),
            "copy_components" => {
                field(value, "source", true, |value| {
                    if value.as_str() == Some("tool") {
                        Ok(())
                    } else {
                        entity_or_block(value)
                    }
                })?;
                fields(value, &["include", "exclude"], |value| {
                    list(value, |value| {
                        self.reference("minecraft:data_component_type", value)
                    })
                })
            }
            "set_fireworks" => {
                field(value, "explosions", false, |value| {
                    standalone_list(value, 256, |value| {
                        Self::component_value("minecraft:firework_explosion", value)
                    })
                })?;
                field(value, "flight_duration", false, |value| {
                    int_in_range(value, 0, 255)
                })
            }
            "set_firework_explosion" => {
                field(value, "shape", false, firework_shape)?;
                fields(value, &["colors", "fade_colors"], |value| {
                    sized_list(value, 256, |value| color(value, 3, false))
                })?;
                fields(value, &["trail", "twinkle"], boolean)
            }
            "set_book_cover" => {
                field(value, "title", false, |value| {
                    filterable(value, |value| limited_string(value, 32))
                })?;
                field(value, "author", false, string)?;
                field(value, "generation", false, |value| {
                    int_in_range(value, 0, 3)
                })
            }
            "set_written_book_pages" | "set_writable_book_pages" => {
                let written = kind.path() == "set_written_book_pages";
                field(value, "pages", true, |value| {
                    let mut content = serde_json::json!({"pages":value.clone()});
                    if written {
                        content["title"] = Value::String(String::new());
                        content["author"] = Value::String(String::new());
                    }
                    Self::component_value(
                        if written {
                            "minecraft:written_book_content"
                        } else {
                            "minecraft:writable_book_content"
                        },
                        &content,
                    )
                })?;
                list_operation(value, if written { usize::MAX } else { 100 })
            }
            "toggle_tooltips" => field(value, "toggles", true, |value| {
                canonical_identifier_keys(value)?;
                for (id, value) in record(value)? {
                    self.reference(
                        "minecraft:data_component_type",
                        &mut Value::String(id.clone()),
                    )?;
                    boolean(value)?;
                }
                Ok(())
            }),
            "set_custom_model_data" => {
                field(value, "floats", false, |value| {
                    standalone_list(value, usize::MAX, |value| {
                        self.number_provider(value, false)
                    })
                })?;
                field(value, "flags", false, |value| {
                    standalone_list(value, usize::MAX, boolean)
                })?;
                field(value, "strings", false, |value| {
                    standalone_list(value, usize::MAX, string)
                })?;
                field(value, "colors", false, |value| {
                    standalone_list(value, usize::MAX, |value| {
                        let original = value.clone();
                        if self.number_provider(value, true).is_ok() {
                            Ok(())
                        } else {
                            *value = original;
                            color(value, 3, false)
                        }
                    })
                })
            }
            _ => Err(format!("Unknown loot function {kind}")),
        }
    }

    fn component_value(id: &str, value: &Value) -> DecodeResult {
        let mut components = Map::new();
        components.insert(id.to_owned(), value.clone());
        let mut template = serde_json::json!({"id":"minecraft:stone", "components":components});
        Self::item_template(&mut template)
    }

    fn slot_source(&self, value: &mut Value) -> DecodeResult {
        if value.is_string() {
            return self.reference("minecraft:slot_source", value);
        }
        if value.is_array() {
            return list(value, |value| self.typed_slot_source(value));
        }
        self.typed_slot_source(value)
    }

    fn typed_slot_source(&self, value: &mut Value) -> DecodeResult {
        record(value)?;
        let kind = identifier(value.get_mut("type").ok_or("Missing field type")?)?;
        self.reference(
            "minecraft:slot_source_type",
            &mut Value::String(kind.to_string()),
        )?;
        match kind.path() {
            "empty" => Ok(()),
            "group" => field(value, "terms", true, |value| {
                self.inline_set("minecraft:slot_source", value, |value| {
                    if value.is_string() {
                        self.reference("minecraft:slot_source", value)
                    } else {
                        self.typed_slot_source(value)
                    }
                })
            }),
            "slot_range" => {
                field(value, "source", false, loot_source)?;
                field(value, "slots", true, slot_range)
            }
            "filtered" | "limit_slots" | "contents" => {
                field(value, "slot_source", true, |value| self.slot_source(value))?;
                match kind.path() {
                    "filtered" => field(value, "item_filter", true, |value| self.item(value)),
                    "limit_slots" => field(value, "limit", true, positive_integer),
                    _ => field(value, "component", true, container_component),
                }
            }
            _ => Err(format!("Unknown slot source {kind}")),
        }
    }
}

fn loot_source(value: &mut Value) -> DecodeResult {
    choice(
        value,
        &[
            "this",
            "attacker",
            "direct_attacker",
            "attacking_player",
            "target_entity",
            "interacting_entity",
            "block_entity",
            "container",
        ],
    )
}

fn slot_range(value: &mut Value) -> DecodeResult {
    let name = value.as_str().ok_or("Expected a slot range")?;
    pumpkin_data::slot_ranges::get_slot_range(name)
        .map(|_| ())
        .ok_or_else(|| format!("Unknown slot range {name}"))
}

fn container_component(value: &mut Value) -> DecodeResult {
    let id = identifier(value)?;
    if [
        "minecraft:container",
        "minecraft:bundle_contents",
        "minecraft:charged_projectiles",
    ]
    .contains(&id.to_string().as_str())
    {
        Ok(())
    } else {
        Err(format!("No items in component {id}"))
    }
}

fn entity_or_block(value: &mut Value) -> DecodeResult {
    if value.as_str() == Some("block_entity") {
        Ok(())
    } else {
        entity_target(value)
    }
}

fn int_in_range(value: &mut Value, min: i32, max: i32) -> DecodeResult {
    let number = integer(value)?;
    if (min..=max).contains(&number) {
        Ok(())
    } else {
        Err(format!("Expected an integer between {min} and {max}"))
    }
}

fn sized_list(
    value: &mut Value,
    max: usize,
    element: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    if value.as_array().ok_or("Expected a list")?.len() > max {
        return Err(format!("List exceeds maximum length {max}"));
    }
    list(value, element)
}

fn list_operation(value: &mut Value, max: usize) -> DecodeResult {
    field(value, "mode", true, |value| {
        choice(
            value,
            &["replace_all", "replace_section", "insert", "append"],
        )
    })?;
    match value["mode"].as_str() {
        Some("replace_section") => {
            field(value, "offset", false, nonnegative_integer)?;
            field(value, "size", false, |value| {
                nonnegative_integer(value)?;
                if usize::try_from(integer(value)?).is_ok_and(|value| value <= max) {
                    Ok(())
                } else {
                    Err("Size exceeds list limit".to_owned())
                }
            })
        }
        Some("insert") => field(value, "offset", false, nonnegative_integer),
        _ => Ok(()),
    }
}

fn standalone_list(
    value: &mut Value,
    max: usize,
    element: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    record(value)?;
    field(value, "values", true, |value| {
        sized_list(value, max, element)
    })?;
    list_operation(value, max)
}

fn limited_string(value: &Value, max: usize) -> DecodeResult {
    if value
        .as_str()
        .ok_or("Expected a string")?
        .encode_utf16()
        .count()
        > max
    {
        Err(format!("String exceeds maximum length {max}"))
    } else {
        Ok(())
    }
}

fn filterable(
    value: &mut Value,
    mut element: impl FnMut(&mut Value) -> DecodeResult,
) -> DecodeResult {
    if value.is_object() {
        field(value, "raw", true, &mut element)?;
        field(value, "filtered", false, element)
    } else {
        element(value)
    }
}

fn firework_shape(value: &mut Value) -> DecodeResult {
    choice(
        value,
        &["small_ball", "large_ball", "star", "creeper", "burst"],
    )
}

impl DefinitionCodecContext {
    fn inline_set(
        &self,
        registry: &str,
        value: &mut Value,
        holder: impl FnMut(&mut Value) -> DecodeResult,
    ) -> DecodeResult {
        if value.as_str().is_some_and(|value| value.starts_with('#')) {
            self.holder_set(registry, value)
        } else {
            holder_set_inline(value, holder)
        }
    }

    pub fn insert_tag(&mut self, registry: String, id: Identifier, entries: Vec<Identifier>) {
        self.tags.insert((registry, id), entries);
    }

    pub fn definition(&self, registry: &str, value: &mut Value) -> DecodeResult {
        match registry {
            "minecraft:predicate" => self.predicate(value),
            "minecraft:loot_table" => self.loot_table(value),
            "minecraft:recipe" => self.recipe(value),
            "minecraft:item_modifier" => self.loot_function(value),
            "minecraft:slot_source" => self.slot_source(value),
            "minecraft:context_int_provider" => self.number_provider(value, true),
            "minecraft:context_float_provider" => self.number_provider(value, false),
            _ => Err(format!("Unsupported definition registry {registry}")),
        }
    }

    pub fn decode_advancement(
        &self,
        id: Identifier,
        json: &str,
    ) -> Result<pumpkin_data::advancement_definition::AdvancementDefinition, String> {
        let mut definition =
            pumpkin_data::advancement_definition::AdvancementDefinition::decode(id, json)?;
        self.advancement(&mut definition)
            .map_err(|error| format!("{}: {error}", definition.id))?;
        for criterion in definition.criteria.values() {
            criterion.conditions();
        }
        Ok(definition)
    }

    pub fn advancement(
        &self,
        definition: &mut pumpkin_data::advancement_definition::AdvancementDefinition,
    ) -> DecodeResult {
        use pumpkin_data::advancement_definition::LootRewards;
        for (name, criterion) in &mut definition.criteria {
            let trigger = criterion.trigger.clone();
            criterion
                .resolve_conditions(|value| self.criterion(&trigger, value))
                .map_err(|error| format!("criteria.{name}.conditions: {error}"))?;
        }
        let mut loot = match &definition.rewards.loot {
            LootRewards::Reference(name) => Value::String(name.clone()),
            LootRewards::Entries(entries) => Value::Array(entries.clone()),
            LootRewards::Inline(value) => Value::Object(value.clone().into_iter().collect()),
        };
        self.loot_tables(&mut loot)
            .map_err(|error| format!("rewards.loot: {error}"))?;
        definition.rewards.loot =
            serde_json::from_value(loot).map_err(|error| error.to_string())?;
        Ok(())
    }
}

fn equipment_slot_group(value: &mut Value) -> DecodeResult {
    choice(
        value,
        &[
            "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
            "saddle",
        ],
    )
}

#[cfg(test)]
mod tests;
