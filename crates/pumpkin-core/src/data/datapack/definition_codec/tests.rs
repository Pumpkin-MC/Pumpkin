use super::*;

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
fn empty_direct_entity_predicate_requires_an_entity() -> Result<(), String> {
    use pumpkin_data::{advancement_condition::CriterionConditions, damage::DamageType};
    let context = DefinitionCodecContext::new()?;
    let definition = context.decode_advancement(Identifier::vanilla_static("test"),
        r#"{"criteria":{"a":{"trigger":"player_killed_entity","conditions":{"killing_blow":{"direct_entity":{}}}}}}"#)?;
    let CriterionConditions::PlayerKilledEntity(predicate) =
        definition.criteria["a"].conditions().as_ref()
    else {
        return Err("Wrong condition type".to_owned());
    };
    assert!(!predicate.matches("breeze", 0.0, 0.0, DamageType::PLAYER_ATTACK, None));
    assert!(predicate.matches(
        "breeze",
        0.0,
        0.0,
        DamageType::PLAYER_ATTACK,
        Some("player")
    ));
    let absent = context.decode_advancement(Identifier::vanilla_static("test"),
        r#"{"criteria":{"a":{"trigger":"player_killed_entity","conditions":{"killing_blow":{"direct_entity":null}}}}}"#)?;
    let CriterionConditions::PlayerKilledEntity(predicate) =
        absent.criteria["a"].conditions().as_ref()
    else {
        return Err("Wrong condition type".to_owned());
    };
    assert!(predicate.matches("breeze", 0.0, 0.0, DamageType::PLAYER_ATTACK, None));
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
