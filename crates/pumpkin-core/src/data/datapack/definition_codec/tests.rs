use super::*;

#[test]
fn runtime_codec_preserves_counts_and_brewing_sets() -> Result<(), String> {
    let context = DefinitionCodecContext::new()?;
    let mut recipe = serde_json::json!({"type":"minecraft:crafting_shapeless", "ingredients":["minecraft:stone"], "result":{"id":"minecraft:diamond", "count":2.0}});
    context.definition("minecraft:recipe", &mut recipe)?;
    assert_eq!(recipe["result"]["count"].as_u64(), Some(2));
    for field in ["input", "reagent"] {
        let mut recipe = serde_json::json!({"type":"minecraft:brewing", "input":{"item":"minecraft:potion"}, "reagent":{"item":"minecraft:stone"}, "output":{"id":"minecraft:potion"}});
        context.definition("minecraft:recipe", &mut recipe)?;
        recipe[field]["item"] = serde_json::json!(["minecraft:stone", "minecraft:diamond"]);
        context.definition("minecraft:recipe", &mut recipe)?;
        let parsed =
            super::super::recipe_loader::parse_recipe("test", "brewing", &recipe.to_string())
                .ok_or("Brewing recipe lost during runtime conversion")?;
        let pumpkin_protocol::codec::recipe::DynamicRecipe::Brewing(parsed) = parsed else {
            return Err("Expected brewing recipe".to_owned());
        };
        let ingredient = if field == "input" {
            parsed.input_item
        } else {
            parsed.reagent
        };
        assert!(ingredient.match_item(&pumpkin_data::item::Item::STONE));
        assert!(ingredient.match_item(&pumpkin_data::item::Item::DIAMOND));
    }
    Ok(())
}

#[test]
fn typed_provider_errors_are_not_empty_ranges() -> Result<(), String> {
    let context = DefinitionCodecContext::new()?;
    assert!(
        context
            .provider_range(
                &mut serde_json::json!({"type":"minecraft:constant", "value":false}),
                true
            )
            .is_err()
    );
    context.provider_range(
        &mut serde_json::json!({"type":"minecraft:constant", "value":1}),
        true,
    )?;
    context.provider_range(&mut serde_json::json!({"min":1,"max":2}), true)?;
    Ok(())
}

#[test]
fn instrument_modifiers_keep_resolved_custom_tags_at_runtime() -> Result<(), String> {
    let mut context = DefinitionCodecContext::new()?;
    context.insert(
        "minecraft:instrument",
        Identifier::vanilla_static("ponder_goat_horn"),
    );
    context.insert_tag(
        "minecraft:instrument".to_owned(),
        Identifier::parse("test:horns").map_err(|error| error.to_string())?,
        vec![Identifier::vanilla_static("ponder_goat_horn")],
    );
    let mut value = serde_json::json!({"pools":[{"rolls":1,"entries":[{"type":"item","name":"goat_horn","modifier":{"type":"set_instrument","options":"#test:horns"}}]}]});
    context.definition("minecraft:loot_table", &mut value)?;
    let table =
        pumpkin_util::loot_table::parser::parse_loot_table_with_references(&value.to_string())
            .ok_or("Instrument modifier lost at runtime")?;
    let drops = crate::world::loot::generate_dynamic_loot(&table, 0);
    let instrument = drops
        .first()
        .and_then(|stack| {
            stack.get_data_component::<pumpkin_data::data_component_impl::InstrumentImpl>()
        })
        .ok_or("Missing instrument")?;
    assert_eq!(instrument.instrument.as_ref(), "minecraft:ponder_goat_horn");
    Ok(())
}

#[test]
fn time_check_period_preserves_java_long_conversion() -> Result<(), String> {
    let mut context = DefinitionCodecContext::new()?;
    context.insert(
        "minecraft:world_clock",
        Identifier::vanilla_static("overworld"),
    );
    for (number, expected) in [
        ("9007199254740993.0", 9_007_199_254_740_993i64),
        ("18446744073709551615.0", -1),
    ] {
        let mut value: Value = serde_json::from_str(&format!(
            r#"{{"type":"time_check","clock":"overworld","period":{number},"value":0}}"#
        ))
        .map_err(|error| error.to_string())?;
        context.definition("minecraft:predicate", &mut value)?;
        assert_eq!(value["period"].as_i64(), Some(expected));
    }
    Ok(())
}

#[test]
fn advancement_codec_matches_26_4_probe() -> Result<(), String> {
    // Results from Advancement.CODEC.parse(JsonOps.INSTANCE, json), official 26.4 server.
    let cases = [
        (r#"{"criteria":{"a":{"trigger":"minecraft:tick"}}}"#, true),
        (r#"{"criteria":{}}"#, false),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:tick","conditions":{"player":{"type":"minecraft:random_chance","chance":0}}}}}"#,
            true,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:tick","conditions":[]}}}"#,
            false,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:inventory_changed","conditions":{"items":[{"count":{"min":2,"max":1}}]}}}}"#,
            false,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:tick"}},"requirements":[["a"],[]]}"#,
            true,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:tick"}},"requirements":[["missing"]]}"#,
            false,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:no_such_trigger"}}}"#,
            false,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:tick","conditions":{"unknown_future":17}}}}"#,
            true,
        ),
        (
            r#"{"criteria":{"a":{"trigger":"minecraft:tick","conditions":{"player":{"type":"minecraft:all_of","terms":[{"type":"minecraft:random_chance","chance":0},{"type":"minecraft:inverted","term":{"type":"minecraft:random_chance","chance":1}}]}}}}}"#,
            true,
        ),
    ];
    let context = DefinitionCodecContext::new()?;
    for (json, accepted) in cases {
        let result = context.decode_advancement(Identifier::vanilla_static("test"), json);
        assert_eq!(result.is_ok(), accepted, "{json}: {result:?}");
    }
    let definition = context.decode_advancement(Identifier::vanilla_static("test"),
        r#"{"criteria":{"a":{"trigger":"tick","conditions":{"unknown_future":17}},"b":{"trigger":"tick"}}}"#)?;
    assert_eq!(
        definition.requirements.requirements,
        vec![
            vec![std::sync::Arc::<str>::from("a")],
            vec![std::sync::Arc::<str>::from("b")]
        ]
    );
    assert!(!definition.sends_telemetry_event);
    assert!(definition.criteria["a"].conditions().is_supported());
    Ok(())
}

#[test]
fn unsupported_nested_constraints_and_invalid_fields_remain_explicit() -> Result<(), String> {
    let context = DefinitionCodecContext::new()?;
    let json = r#"{"criteria":{"a":{"trigger":"tick","conditions":{"player":{"type":"all_of","terms":[{"type":"random_chance","chance":0},{"type":"inverted","term":{"type":"entity_scores","entity":"this","scores":{"score":1}}}]}}}}}"#;
    let definition = context.decode_advancement(Identifier::vanilla_static("test"), json)?;
    let criterion = &definition.criteria["a"];
    assert!(!criterion.conditions().is_supported());
    assert_eq!(criterion.conditions().unsupported_paths(), ["player"]);
    assert_eq!(
        criterion.source_conditions()["player"]["terms"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    for invalid in [
        r#"{"criteria":{"broken":{"trigger":"tick","conditions":{"player":{"type":"random_chance","chance":true}}}}}"#,
        r#"{"criteria":{"broken":{"trigger":"consume_item","conditions":{"item":{"items":"minecraft:no_such_item"}}}}}"#,
    ] {
        let error = context
            .decode_advancement(Identifier::vanilla_static("test"), invalid)
            .unwrap_err();
        assert!(error.contains("minecraft:test"), "{error}");
        assert!(error.contains("criteria.broken.conditions"), "{error}");
    }
    Ok(())
}

#[test]
fn empty_direct_entity_predicate_survives_compilation() -> Result<(), String> {
    use pumpkin_data::advancement_condition::CriterionConditions;
    let context = DefinitionCodecContext::new()?;
    let cases = [
        (serde_json::json!({}), true),
        (serde_json::Value::Null, false),
    ];
    for (direct_entity, expected) in cases {
        let json = serde_json::json!({"criteria": {"a": {
            "trigger": "player_killed_entity",
            "conditions": {"killing_blow": {"direct_entity": direct_entity}}
        }}});
        let definition =
            context.decode_advancement(Identifier::vanilla_static("test"), &json.to_string())?;
        let CriterionConditions::KilledByEntity {
            killing_blow: Some(predicate),
            ..
        } = definition.criteria["a"].conditions().as_ref()
        else {
            return Err("Wrong condition type".to_owned());
        };
        assert_eq!(predicate.direct_entity.is_some(), expected);
    }
    Ok(())
}

#[test]
fn loot_table_sets_bind_to_each_generation_and_empty_means_none() -> Result<(), String> {
    use pumpkin_data::advancement_condition::CriterionConditions;
    let mut context = DefinitionCodecContext::new()?;
    let first = Identifier::parse("example:first").map_err(|error| error.to_string())?;
    let second = Identifier::parse("example:second").map_err(|error| error.to_string())?;
    let tag = Identifier::parse("example:tables").map_err(|error| error.to_string())?;
    context.insert("minecraft:loot_table", first.clone());
    context.insert("minecraft:loot_table", second.clone());
    let source = r##"{"criteria":{"a":{"trigger":"player_generates_container_loot","conditions":{"loot_tables":"#example:tables"}}}}"##;
    let mut generations = Vec::new();
    for entries in [vec![first], vec![second], Vec::new()] {
        context.insert_tag("minecraft:loot_table".into(), tag.clone(), entries);
        generations.push(context.decode_advancement(Identifier::vanilla_static("test"), source)?);
    }
    for (definition, expected) in
        generations
            .iter()
            .zip([(true, false), (false, true), (false, false)])
    {
        let CriterionConditions::PlayerGeneratesContainerLoot(tables) =
            definition.criteria["a"].conditions().as_ref()
        else {
            return Err("Wrong condition type".into());
        };
        assert_eq!(tables.matches_identifier("example:first"), expected.0);
        assert_eq!(tables.matches_identifier("example:second"), expected.1);
    }
    for (tables, expected) in [
        (serde_json::json!({}), false),
        (serde_json::json!([{}]), false),
        (serde_json::json!(["example:first", {}]), true),
    ] {
        let source = serde_json::json!({"criteria":{"a":{"trigger":"player_generates_container_loot","conditions":{"loot_tables":tables}}}});
        let definition =
            context.decode_advancement(Identifier::vanilla_static("test"), &source.to_string())?;
        let CriterionConditions::PlayerGeneratesContainerLoot(tables) =
            definition.criteria["a"].conditions().as_ref()
        else {
            return Err("Wrong condition type".into());
        };
        assert_eq!(tables.matches_identifier("example:first"), expected);
        assert!(!tables.matches_identifier("example:second"));
    }
    Ok(())
}
