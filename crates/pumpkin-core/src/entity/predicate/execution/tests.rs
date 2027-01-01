use super::*;
use crate::{data::datapack::advancement_resources, entity::ai::test_support, world::loot};
use pumpkin_data::{
    dimension::Dimension,
    item::Item,
    item_stack::ItemStack,
    statistic::{CustomStatistic, StatisticCategory},
};
use pumpkin_util::{identifier::Identifier, random::xoroshiro128::Xoroshiro};
use serde_json::json;
use std::sync::atomic::Ordering;

#[test]
fn shared_conditions_preserve_missing_context_and_reject_invalid_inversion() {
    let params = LootContextParameters::default();
    for (value, expected) in [
        (json!({"type":"entity_properties", "entity":"this"}), true),
        (
            json!({"type":"entity_properties", "entity":"this", "predicate":{}}),
            false,
        ),
        (json!({"type":"location_check"}), false),
        (json!({"type":"match_tool"}), false),
        (json!({"type":"weather_check", "raining":false}), false),
        (json!({"type":"damage_source_properties"}), false),
        (
            json!({"type":"int_value_check","value":5,"test":{"min":5,"max":5}}),
            true,
        ),
        (
            json!({"type":"int_value_check","value":4,"test":{"min":5}}),
            false,
        ),
        (
            json!({"type":"float_value_check","value":16777217,"test":16777216}),
            true,
        ),
        (
            json!({"type":"enchantment_active_check","active":false}),
            false,
        ),
        (
            json!({"type":"time_check","clock":"example:clock","value":0}),
            false,
        ),
        (json!({"type":"all_of", "terms":[]}), true),
        (json!({"type":"any_of", "terms":[]}), false),
        (json!({"type":"inverted", "term":{"type":"unknown"}}), false),
        (json!({"type":"inverted", "term":"example:missing"}), false),
        (
            json!({"type":"inverted", "term":{"type":"weather_check", "raining":7}}),
            false,
        ),
        (
            json!({"type":"all_of", "terms":[{"type":"random_chance", "chance":1}, {"type":"inverted", "term":{"type":"random_chance", "chance":0}}]}),
            true,
        ),
    ] {
        assert_eq!(
            loot::evaluate_predicate_value(&value, &params),
            expected,
            "{value}"
        );
    }
    for (condition, params, expected) in [
        (
            json!({"type":"enchantment_active_check","active":true}),
            LootContextParameters {
                enchantment_active: Some(true),
                ..Default::default()
            },
            true,
        ),
        (
            json!({"type":"weather_check","raining":false}),
            LootContextParameters::default(),
            false,
        ),
        (
            json!({"type":"float_value_check","value":16777217,"test":16777216}),
            LootContextParameters::default(),
            true,
        ),
        (
            json!({"type":"inverted","term":{"type":"int_value_check","value":1.5,"test":1}}),
            LootContextParameters::default(),
            false,
        ),
    ] {
        let table = crate::data::datapack::loot_table_loader::parse_loot_table(&json!({"pools":[{"rolls":1,"entries":[{"type":"item","name":"minecraft:diamond","conditions":[condition]}]}]}).to_string()).expect("valid loot table");
        assert_eq!(
            !loot::generate_dynamic_loot_with_context(&table, 0, &params).is_empty(),
            expected
        );
    }
    let condition = ContextPredicate::compile(&json!({"type":"all_of","terms":[
        {"type":"random_chance","chance":0}, {"type":"random_chance","chance":1}
    ]}))
    .expect("valid condition");
    let mut random = Xoroshiro::from_seed(23);
    let mut expected = Xoroshiro::from_seed(23);
    assert!(!matches_loot_context_with_rng(
        &condition,
        &params,
        &mut random
    ));
    expected.next_f32();
    assert_eq!(
        random.next_i64(),
        expected.next_i64(),
        "all_of must short circuit using the caller's random source"
    );
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    clippy::too_many_lines,
    reason = "exercises the full shared predicate pipeline; the guard is dropped before awaits"
)]
async fn player_predicates_gate_advancements_and_loot_with_the_same_context()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Shared")?;
    let pack = folder.path().join("datapacks/shared");
    for kind in ["predicate", "advancement", "loot_table"] {
        std::fs::create_dir_all(pack.join("data/example").join(kind))?;
    }
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"test","min_format":129,"max_format":129}}"#,
    )?;
    let predicate = json!({"type":"entity_properties","entity":"this","predicate":{
        "minecraft:entity_type":"minecraft:player",
        "minecraft:equipment":{"mainhand":{"items":"minecraft:diamond"},"offhand":{"items":"minecraft:apple"}},
        "minecraft:slots":{"inventory.*":{"items":"minecraft:emerald"}},
        "minecraft:location":{"dimension":"minecraft:overworld"},
        "minecraft:type_specific/player":{
            "level":{"min":5,"max":7}, "food":{"level":20,"saturation":{"min":5}},
            "gamemode":["survival"],
            "stats":[{"type":"minecraft:custom","stat":"minecraft:jump","value":{"min":3,"max":3}}],
            "recipes":{"example:unknown":false},
            "advancements":{"example:prior":false}, "input":{"jump":true,"sneak":false}
        }
    }});
    std::fs::write(
        pack.join("data/example/predicate/player.json"),
        predicate.to_string(),
    )?;
    std::fs::write(
        pack.join("data/example/advancement/prior.json"),
        r#"{"criteria":{"a":{"trigger":"impossible"}}}"#,
    )?;
    std::fs::write(
        pack.join("data/example/advancement/gated.json"),
        r#"{"criteria":{"a":{"trigger":"tick","conditions":{"player":"example:player"}}}}"#,
    )?;
    std::fs::write(
        pack.join("data/example/loot_table/reward.json"),
        r#"{"pools":[{"rolls":1,"entries":[{"type":"item","name":"minecraft:emerald","conditions":["example:player"]}]}]}"#,
    )?;
    let resources = advancement_resources::prepare(folder.path(), &["file/shared".to_owned()])?;
    server
        .datapack_manager
        .advancement_definitions
        .store(resources.clone());
    let mut state = player
        .advancements
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.set_player(&player);
    state.rebind(resources.clone());
    drop(state);
    player
        .inventory
        .set_stack_in_hand(pumpkin_util::Hand::Right, ItemStack::new(1, &Item::DIAMOND));
    player
        .inventory
        .set_stack_in_hand(pumpkin_util::Hand::Left, ItemStack::new(1, &Item::APPLE));
    player
        .inventory
        .set_slot(9, ItemStack::new(1, &Item::EMERALD));
    player.last_input.store(1 << 4, Ordering::Relaxed);
    player
        .stats
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set(StatisticCategory::Custom, CustomStatistic::Jump as i32, 3);
    let params = LootContextParameters {
        world: Some(&world),
        this_entity: Some(player.as_ref()),
        position: Some(player.position()),
        ..Default::default()
    };
    let table = resources
        .loot_tables
        .get("example:reward")
        .ok_or("missing loot table")?;
    for (level, expected) in [(4, false), (5, true), (7, true), (8, false)] {
        player.experience_level.store(level, Ordering::Relaxed);
        assert_eq!(
            loot::evaluate_predicate("example:player", &params),
            expected
        );
        assert_eq!(
            !loot::generate_dynamic_loot_with_context(table, 0, &params).is_empty(),
            expected
        );
    }
    player.experience_level.store(5, Ordering::Relaxed);
    for jumps in [2, 4] {
        player
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set(
                StatisticCategory::Custom,
                CustomStatistic::Jump as i32,
                jumps,
            );
        assert!(!loot::evaluate_predicate("example:player", &params));
    }
    player
        .stats
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .set(StatisticCategory::Custom, CustomStatistic::Jump as i32, 3);
    player.trigger_criterion_event("minecraft:tick", |_| true);
    let id = Identifier::parse("example:gated")?;
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(AdvancementProgress::is_done)
    );
    assert!(!loot::evaluate_predicate(
        "example:player",
        &LootContextParameters {
            this_entity: None,
            ..params.clone()
        }
    ));
    player
        .inventory
        .set_stack_in_hand(pumpkin_util::Hand::Right, ItemStack::EMPTY.clone());
    assert!(!loot::evaluate_predicate("example:player", &params));
    player
        .inventory
        .set_stack_in_hand(pumpkin_util::Hand::Right, ItemStack::new(1, &Item::DIAMOND));
    player.inventory.set_slot(9, ItemStack::EMPTY.clone());
    assert!(!loot::evaluate_predicate("example:player", &params));
    player
        .inventory
        .set_slot(9, ItemStack::new(1, &Item::EMERALD));
    player
        .inventory
        .set_stack_in_hand(pumpkin_util::Hand::Left, ItemStack::EMPTY.clone());
    assert!(!loot::evaluate_predicate("example:player", &params));
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "covers structures, world time, and damage bounds in one shared pipeline"
)]
async fn shared_locations_use_saved_structure_pieces_and_damage_uses_separate_amounts()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_world::chunk::ChunkData;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Bounds")?;
    let position = Vector3::new(1.0, 65.0, 1.0);
    let params = LootContextParameters {
        world: Some(&world),
        position: Some(position),
        ..Default::default()
    };
    let mut level_info = (*world.level_info.load_full()).clone();
    level_info.day_time = 12000;
    world.level_info.store(std::sync::Arc::new(level_info));
    assert!(world.set_time_of_day(12000).is_ok());
    assert!(loot::evaluate_predicate_value(
        &json!({"type":"time_check", "value":{"min":12000,"max":12000}}),
        &params
    ));
    assert!(world.set_time_of_day(12001).is_ok());
    assert!(!loot::evaluate_predicate_value(
        &json!({"type":"time_check", "value":{"min":12000,"max":12000}}),
        &params
    ));
    let condition = json!({"type":"location_check","predicate":{"structures":"minecraft:fortress", "dimension":"minecraft:overworld", "position":{"y":{"min":65,"max":67}}}});
    assert!(!loot::evaluate_predicate_value(&condition, &params));
    let chunk = ChunkData::empty_sync(0, 0);
    let mut piece = NbtCompound::new();
    piece.put("BB", NbtTag::IntArray(vec![1, 65, 1, 3, 67, 3]));
    let mut start = NbtCompound::new();
    start.put_list("Children", vec![NbtTag::Compound(piece)]);
    let mut starts = NbtCompound::new();
    starts.put_compound("minecraft:fortress", start);
    let mut references = NbtCompound::new();
    references.put("minecraft:fortress", NbtTag::LongArray(vec![0]));
    let mut structures = NbtCompound::new();
    structures.put_compound("starts", starts);
    structures.put_compound("References", references);
    chunk
        .preserved_tags
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .put_compound("structures", structures);
    world
        .level
        .loaded_chunks
        .insert(BlockPos::new(1, 65, 1).chunk_position(), chunk);
    assert!(loot::evaluate_predicate_value(&condition, &params));
    let table = crate::data::datapack::loot_table_loader::parse_loot_table(&json!({"pools":[{"rolls":1,"entries":[{"type":"item","name":"minecraft:diamond","conditions":[condition.clone()]}]}]}).to_string()).ok_or("invalid loot table")?;
    assert_eq!(
        loot::generate_dynamic_loot_with_context(&table, 0, &params).len(),
        1
    );
    for (position, expected) in [
        (Vector3::new(3.0, 67.0, 3.0), true),
        (Vector3::new(4.0, 67.0, 3.0), false),
        (Vector3::new(1.0, 64.0, 1.0), false),
    ] {
        assert_eq!(
            loot::evaluate_predicate_value(
                &condition,
                &LootContextParameters {
                    position: Some(position),
                    ..params.clone()
                }
            ),
            expected
        );
    }
    assert!(!loot::evaluate_predicate_value(
        &json!({"type":"location_check","predicate":{"structures":"minecraft:desert_pyramid"}}),
        &params
    ));
    world.level.loaded_chunks.clear();
    assert!(!loot::evaluate_predicate_value(&condition, &params));
    let predicate = DamageContextPredicate {
        dealt: Some(FloatBounds {
            min: Some(8.0),
            max: Some(10.0),
        }),
        taken: Some(FloatBounds {
            min: Some(2.0),
            max: Some(4.0),
        }),
        source_entity: None,
        blocked: None,
        damage_type: None,
    };
    for (dealt, taken, expected) in [
        (8.0, 2.0, true),
        (10.0, 4.0, true),
        (7.0, 3.0, false),
        (11.0, 3.0, false),
        (9.0, 1.0, false),
        (9.0, 5.0, false),
    ] {
        assert_eq!(
            DamageEventContext {
                kind: DamageType::GENERIC,
                direct: None,
                cause: None,
                dealt,
                taken,
                blocked: false
            }
            .matches(&predicate, &player),
            expected
        );
    }
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[test]
fn reload_rejects_recursive_named_conditions_even_under_negation()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let pack = folder.path().join("datapacks/cycle");
    let predicates = pack.join("data/example/predicate");
    std::fs::create_dir_all(&predicates)?;
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"test","min_format":129,"max_format":129}}"#,
    )?;
    std::fs::write(predicates.join("a.json"), r#""example:b""#)?;
    std::fs::write(
        predicates.join("b.json"),
        r#"{"type":"inverted","term":"example:a"}"#,
    )?;
    assert!(advancement_resources::prepare(folder.path(), &["file/cycle".to_owned()]).is_err());
    std::fs::write(
        predicates.join("b.json"),
        r#"{"type":"random_chance","chance":1}"#,
    )?;
    let snapshot = advancement_resources::prepare(folder.path(), &["file/cycle".to_owned()])?;
    assert!(loot::evaluate_predicate(
        "example:a",
        &LootContextParameters {
            predicates: Some(&snapshot.predicates),
            ..Default::default()
        }
    ));
    Ok(())
}

#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "the advancements guard is dropped before the server shutdown await"
)]
async fn advancement_damage_events_keep_dealt_and_taken_amounts_distinct()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::data::datapack::{
        definition_codec::DefinitionCodecContext, resource_snapshot::ResourceSnapshot,
    };
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, damage::DamageType, dimension::Dimension,
    };
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Damage")?;
    let id = Identifier::vanilla_static("damage_event");
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(
        id.clone(),
        r#"{"criteria":{"a":{"trigger":"player_hurt_entity","conditions":{"damage":{"dealt":{"min":8,"max":10},"taken":{"min":2,"max":4}},"entity":{"type":"entity_properties","entity":"this","predicate":{"minecraft:entity_type":"minecraft:player"}}}}}}"#,
    )?);
    let mut state = player
        .advancements
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.set_player(&player);
    state.rebind(Arc::new(ResourceSnapshot::from(
        AdvancementDefinitions::new([(id.clone(), definition)].into()),
    )));
    drop(state);
    let victim: &dyn EntityBase = player.as_ref();
    for (dealt, taken, expected) in [
        (9.0, 1.0, false),
        (7.0, 3.0, false),
        (11.0, 3.0, false),
        (9.0, 5.0, false),
        (8.0, 2.0, true),
    ] {
        player.trigger_damage_event(
            "minecraft:player_hurt_entity",
            victim,
            &DamageEventContext {
                kind: DamageType::GENERIC,
                direct: None,
                cause: None,
                dealt,
                taken,
                blocked: false,
            },
        );
        let done = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&id)
            .is_some_and(AdvancementProgress::is_done);
        assert_eq!(done, expected, "dealt={dealt}, taken={taken}");
    }
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[test]
fn movement_predicate_uses_axis_and_squared_speed_bounds() {
    let bounds = [
        None,
        None,
        None,
        Some(FloatBounds {
            min: Some(2.0),
            max: Some(3.0),
        }),
        Some(FloatBounds {
            min: Some(0.5),
            max: None,
        }),
        None,
        Some(FloatBounds {
            min: Some(0.5),
            max: Some(2.0),
        }),
    ];
    assert!(matches_movement(&bounds, [2.0, 0.0, 0.0], 1.0));
    assert!(!matches_movement(&bounds, [0.0, 0.0, 0.0], 1.0));
    assert!(!matches_movement(&bounds, [2.0, 0.0, 0.0], 2.5));
}

#[tokio::test]
async fn entity_predicates_match_tick_movement_effects_and_tags()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Predicates")?;
    let origin = player.position();
    let compile = |value| ContextEntity::compile(&value).expect("entity predicate compiles");

    assert!(!matches_entity(
        &compile(json!({"minecraft:type_specific/fishing_hook": {}})),
        player.as_ref(),
        &world,
        origin,
    ));
    let hook = crate::entity::Entity::new(
        world.clone(),
        origin,
        &pumpkin_data::entity::EntityType::FISHING_BOBBER,
    );
    assert!(matches_entity(
        &compile(json!({"minecraft:type_specific/fishing_hook": {}})),
        &hook,
        &world,
        origin,
    ));

    player.get_entity().tick_count.store(10, Ordering::Relaxed);
    assert!(matches_entity(
        &compile(json!({"minecraft:periodic_tick": 5})),
        player.as_ref(),
        &world,
        origin
    ));
    assert!(!matches_entity(
        &compile(json!({"minecraft:periodic_tick": 6})),
        player.as_ref(),
        &world,
        origin
    ));

    player
        .get_entity()
        .movement
        .store(Vector3::new(0.1, 0.0, 0.0));
    assert!(matches_entity(
        &compile(json!({"minecraft:movement": {"x": 2.0, "speed": 2.0}})),
        player.as_ref(),
        &world,
        origin
    ));
    assert!(!matches_entity(
        &compile(json!({"minecraft:movement": {"x": 1.0}})),
        player.as_ref(),
        &world,
        origin
    ));

    player.add_effect(pumpkin_data::potion::Effect::new(
        &pumpkin_data::effect::StatusEffect::SPEED,
        100,
        1,
    ));
    assert!(matches_entity(
        &compile(json!({"minecraft:effects": {"minecraft:speed": {
            "amplifier": 1, "duration": {"min": 50}
        }}})),
        player.as_ref(),
        &world,
        origin
    ));
    assert!(!matches_entity(
        &compile(json!({"minecraft:effects": {"minecraft:speed": {"amplifier": 2}}})),
        player.as_ref(),
        &world,
        origin
    ));

    player
        .get_entity()
        .scoreboard_tags
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert("marked".to_owned());
    assert!(matches_entity(
        &compile(json!({"minecraft:entity_tags": {
            "any_of": ["marked"], "all_of": ["marked"], "none_of": ["plain"]
        }})),
        player.as_ref(),
        &world,
        origin
    ));
    assert!(!matches_entity(
        &compile(json!({"minecraft:entity_tags": {"none_of": ["marked"]}})),
        player.as_ref(),
        &world,
        origin
    ));
    assert!(!matches_entity(
        &compile(json!({"minecraft:entity_tags": {"any_of": []}})),
        player.as_ref(),
        &world,
        origin
    ));

    server.stop();
    server.shutdown().await;
    Ok(())
}
