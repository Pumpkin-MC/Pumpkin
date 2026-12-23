const DEPENDENCY_BASE: &[(&str, &str)] = &[
    (
        "data/example/advancement/test.json",
        r##"{"criteria":{"item":{"trigger":"inventory_changed","conditions":{"items":[{"items":"#example:goods"}]}}},"rewards":{"loot":["example:reward"],"recipes":["example:entry"],"function":"example:run"}}"##,
    ),
    (
        "data/example/tags/item/goods.json",
        r#"{"values":["minecraft:stone"]}"#,
    ),
    ("data/example/function/run.mcfunction", "say lower"),
    ("data/example/function/removed.mcfunction", "say removed"),
    (
        "data/example/predicate/rule.json",
        r#"{"type":"weather_check","raining":true}"#,
    ),
    (
        "data/example/loot_table/reward.json",
        r#"{"pools":[{"rolls":1,"entries":[{"type":"loot_table","value":"example:child"}]}]}"#,
    ),
    (
        "data/example/loot_table/child.json",
        r##"{"pools":[{"rolls":1,"entries":[{"type":"tag","items":"#example:goods","expand":false}]}]}"##,
    ),
    (
        "data/example/recipe/entry.json",
        r#"{"type":"crafting_shapeless","ingredients":["minecraft:stone"],"result":{"id":"minecraft:diamond"}}"#,
    ),
];

const DEPENDENCY_OVERRIDES: &[(&str, &str)] = &[
    ("data/example/function/run.mcfunction", "say upper"),
    ("active/data/example/function/run.mcfunction", "say overlay"),
    (
        "data/example/tags/item/goods.json",
        r#"{"replace":true,"values":["minecraft:diamond"]}"#,
    ),
    (
        "data/example/predicate/rule.json",
        r#"{"type":"weather_check","raining":false}"#,
    ),
    (
        "active/data/example/recipe/entry.json",
        r#"{"type":"crafting_shapeless","ingredients":["minecraft:dirt"],"result":{"id":"minecraft:emerald"}}"#,
    ),
];

use super::*;
use std::io::Write;

const DEFINITION: &str = r#"{"criteria":{"a":{"trigger":"minecraft:impossible"}}}"#;
const REPLACEMENT: &str = r#"{"criteria":{"b":{"trigger":"minecraft:tick"}}}"#;
const META: &str = r#"{"pack":{"description":"test","min_format":[129,0],"max_format":[129,0]}}"#;

#[test]
fn malformed_archive_metadata_does_not_discard_valid_packs()
-> Result<(), Box<dyn std::error::Error>> {
    let world = tempfile::tempdir()?;
    pack(world.path(), "broken.zip", "{", &[])?;
    pack(
        world.path(),
        "valid.zip",
        META,
        &[("data/example/advancement/kept.json", DEFINITION)],
    )?;
    let snapshot = prepare(
        world.path(),
        &["file/broken.zip".to_owned(), "file/valid.zip".to_owned()],
    )?;
    assert!(
        snapshot
            .definitions
            .contains_key(&Identifier::parse("example:kept")?)
    );
    Ok(())
}

#[test]
fn resource_extensions_and_function_aliases() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["resources", "resources.zip"] {
        let world = tempfile::tempdir()?;
        pack(
            world.path(),
            name,
            META,
            &[
                ("data/example/functions/run.mcfunction", "say alias"),
                ("data/example/function/ignored.json", "invalid"),
                ("data/example/recipe/ignored.mcfunction", "invalid"),
                ("data/example/tags/function/ignored.mcfunction", "invalid"),
            ],
        )?;
        pack(
            world.path(),
            "override",
            META,
            &[("data/example/function/run.mcfunction", "say winner")],
        )?;
        let snapshot = prepare(
            world.path(),
            &[format!("file/{name}"), "file/override".to_owned()],
        )?;
        assert!(snapshot.functions.contains_key("example:run"));
        assert!(!snapshot.functions.contains_key("example:ignored"));
        assert_eq!(
            snapshot
                .pack_counts
                .get(&format!("file/{name}"))
                .map_or(0, |count| count.1),
            0
        );
    }
    let world = tempfile::tempdir()?;
    pack(
        world.path(),
        "unused",
        META,
        &[("data/example/notes.json", "notes")],
    )?;
    fs::write(
        world
            .path()
            .join("datapacks/unused/data/example/notes.json"),
        [0xff],
    )?;
    prepare(world.path(), &["file/unused".to_owned()])?;
    Ok(())
}

#[test]
fn malformed_tags_do_not_create_empty_definitions() -> Result<(), Box<dyn std::error::Error>> {
    for name in ["tags", "tags.zip"] {
        let world = tempfile::tempdir()?;
        pack(
            world.path(),
            name,
            META,
            &[
                (
                    "data/example/tags/item/broken.json",
                    r#"{"replace":true,"values":false}"#,
                ),
                ("data/example/tags/item/empty.json", r#"{"values":[]}"#),
                (
                    "data/example/tags/item/retained.json",
                    r#"{"values":["minecraft:stone"]}"#,
                ),
            ],
        )?;
        pack(
            world.path(),
            "override",
            META,
            &[(
                "data/example/tags/item/retained.json",
                r#"{"replace":true,"values":[false]}"#,
            )],
        )?;
        let snapshot = prepare(
            world.path(),
            &[format!("file/{name}"), "file/override".to_owned()],
        )?;
        let key = |id| {
            Ok::<_, Box<dyn std::error::Error>>((
                "minecraft:item".to_owned(),
                Identifier::parse(id)?,
            ))
        };
        assert!(!snapshot.tags.contains_key(&key("example:broken")?));
        assert!(snapshot.tags[&key("example:empty")?].is_empty());
        assert_eq!(
            snapshot.tags[&key("example:retained")?],
            [Identifier::parse("minecraft:stone")?]
        );
    }
    Ok(())
}

#[test]
fn optional_tag_dependencies_and_empty_tags_use_their_own_generation()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::player::advancement::predicate::CriterionConditions;
    let world = tempfile::tempdir()?;
    let entries = [
        (
            "data/example/advancement/test.json",
            r##"{"criteria":{"item":{"trigger":"inventory_changed","conditions":{"items":[{"items":"#example:a"}]}}}}"##,
        ),
        (
            "data/example/tags/item/a.json",
            r##"{"values":[{"id":"#example:z","required":false}]}"##,
        ),
        (
            "data/example/tags/item/z.json",
            r#"{"values":["minecraft:stone","minecraft:diamond"]}"#,
        ),
        ("data/example/function/a.mcfunction", "say a"),
        ("data/example/function/z.mcfunction", "say z"),
        (
            "data/example/tags/function/run.json",
            r#"{"values":["example:z","example:a","example:z"]}"#,
        ),
        (
            "data/example/recipe/empty.json",
            r##"{"type":"crafting_shapeless","ingredients":["#example:a"],"result":{"id":"minecraft:diamond"}}"##,
        ),
        (
            "data/example/loot_table/all.json",
            r##"{"pools":[{"rolls":1,"entries":[{"type":"tag","items":"#example:a","expand":false}]}]}"##,
        ),
        (
            "data/example/loot_table/one.json",
            r##"{"pools":[{"rolls":1,"entries":[{"type":"tag","items":"#example:a","expand":true}]}]}"##,
        ),
    ];
    pack(world.path(), "tags.zip", META, &entries)?;
    let enabled = ["file/tags.zip".to_owned()];
    let first = prepare(world.path(), &enabled)?;
    let id = Identifier::parse("example:test")?;
    let first_conditions = first.definitions[&id].criteria["item"].conditions();
    let CriterionConditions::InventoryStackEvent {
        items: first_items, ..
    } = first_conditions.as_ref()
    else {
        return Err("Wrong condition type".into());
    };
    let diamond = pumpkin_data::item_stack::ItemStack::new(1, &pumpkin_data::item::Item::DIAMOND);
    assert!(
        first_items
            .first()
            .ok_or("missing item predicate")?
            .matches(&diamond)
    );
    let drops = crate::world::loot::generate_dynamic_loot(&first.loot_tables["example:all"], 0);
    assert_eq!(
        drops.iter().map(|stack| stack.item).collect::<Vec<_>>(),
        [
            &pumpkin_data::item::Item::STONE,
            &pumpkin_data::item::Item::DIAMOND
        ]
    );
    assert_eq!(
        crate::world::loot::generate_dynamic_loot(&first.loot_tables["example:one"], 0).len(),
        1
    );
    assert_eq!(
        first.function_tags["example:run"],
        ["example:z", "example:a"]
    );
    let mut replacement = entries.to_vec();
    replacement[2].1 = r#"{"values":[]}"#;
    pack(world.path(), "tags.zip", META, &replacement)?;
    let second = prepare(world.path(), &enabled)?;
    let second_conditions = second.definitions[&id].criteria["item"].conditions();
    let CriterionConditions::InventoryStackEvent {
        items: second_items,
        ..
    } = second_conditions.as_ref()
    else {
        return Err("Wrong condition type".into());
    };
    assert!(
        !second_items
            .first()
            .ok_or("missing item predicate")?
            .matches(&diamond)
    );
    assert!(
        first_items
            .first()
            .ok_or("missing item predicate")?
            .matches(&diamond)
    );
    assert_eq!(second.recipes.len(), 1);
    assert!(
        crate::world::loot::generate_dynamic_loot(&second.loot_tables["example:all"], 0).is_empty()
    );
    assert!(
        first.contains_registry_entry("minecraft:item", &Identifier::parse("minecraft:diamond")?)
    );
    Ok(())
}

#[test]
fn directory_and_zip_dependencies_share_selection_and_failed_reload()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::data::datapack::DatapackManager;
    use crate::server::recipe::RecipeManager;
    for upper in ["upper", "upper.zip"] {
        let world = tempfile::tempdir()?;
        pack(world.path(), "lower", META, DEPENDENCY_BASE)?;
        let metadata = r#"{"pack":{"description":"test","min_format":129,"max_format":129},"filter":{"block":[{"namespace":"example","path":"function/removed.mcfunction"}]},"overlays":{"entries":[{"directory":"active","min_format":129,"max_format":129}]}}"#;
        let entries = DEPENDENCY_OVERRIDES;
        pack(world.path(), upper, metadata, entries)?;
        let datapacks = DatapackManager::new();
        let recipes = RecipeManager::new();
        let enabled = vec!["file/lower".to_owned(), format!("file/{upper}")];
        datapacks.load_all(world.path(), &enabled, &recipes)?;
        assert_eq!(datapacks.get_functions()["example:run"], ["say overlay"]);
        assert!(!datapacks.get_functions().contains_key("example:removed"));
        assert_eq!(
            datapacks
                .get_predicate("example:rule")
                .ok_or("Missing predicate")?["raining"],
            false
        );
        let old_loot = datapacks
            .get_loot_table("example:reward")
            .ok_or("Missing loot table")?;
        let drops = old_loot.generate_loot(0);
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].item, &pumpkin_data::item::Item::DIAMOND);
        let loaded_recipes = recipes.get_dynamic_recipes_internal();
        assert_eq!(loaded_recipes.len(), 1);
        let pumpkin_protocol::codec::recipe::DynamicRecipe::Crafting(recipe) = &loaded_recipes[0]
        else {
            return Err("Wrong recipe type".into());
        };
        let pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shapeless { result, .. } = recipe
        else {
            return Err("Wrong crafting recipe type".into());
        };
        assert_eq!(result.item_id, "minecraft:emerald");
        assert!(datapacks.is_in_tag("item", "example:goods", "minecraft:diamond"));
        assert!(!datapacks.is_in_tag("item", "example:goods", "minecraft:stone"));
        let definition = datapacks
            .get_advancement("example:test")
            .ok_or("Missing advancement")?;
        assert_eq!(
            definition.criteria["item"].source_conditions()["items"][0]["items"],
            serde_json::json!(["minecraft:diamond"])
        );
        let mut changed = entries.to_vec();
        changed[2].1 = r#"{"replace":true,"values":["minecraft:stone"]}"#;
        pack(world.path(), upper, metadata, &changed)?;
        datapacks.load_all(world.path(), &enabled, &recipes)?;
        assert_eq!(
            datapacks
                .get_loot_table("example:reward")
                .ok_or("Missing reloaded loot")?
                .generate_loot(0)[0]
                .item,
            &pumpkin_data::item::Item::STONE
        );
        assert_eq!(
            old_loot.generate_loot(0)[0].item,
            &pumpkin_data::item::Item::DIAMOND
        );
        let previous = datapacks.advancement_definitions.load_full();
        let mut invalid = entries.to_vec();
        invalid.push(("data/example/advancement/test.json", "{"));
        pack(world.path(), upper, metadata, &invalid)?;
        assert!(
            datapacks
                .load_all(world.path(), &enabled, &recipes)
                .is_err()
        );
        assert!(Arc::ptr_eq(
            &previous,
            &datapacks.advancement_definitions.load_full()
        ));
        assert_eq!(datapacks.get_functions()["example:run"], ["say overlay"]);
        assert_eq!(recipes.get_dynamic_recipes_internal().len(), 1);
    }
    Ok(())
}

#[test]
fn runtime_mutations_update_resource_identities() -> Result<(), Box<dyn std::error::Error>> {
    use crate::data::datapack::DatapackManager;
    use crate::server::recipe::RecipeManager;
    let world = tempfile::tempdir()?;
    pack(world.path(), "mutations.zip", META, DEPENDENCY_BASE)?;
    let datapacks = DatapackManager::new();
    let recipes = RecipeManager::new();
    datapacks.load_all(world.path(), &["file/mutations.zip".to_owned()], &recipes)?;
    let loaded_recipes = recipes.get_dynamic_recipes_internal();
    recipes.add_recipes(Vec::new());
    assert!(
        datapacks
            .advancement_definitions
            .load()
            .json("minecraft:recipe", "example:entry")
            .is_some()
    );
    recipes.set_recipes(loaded_recipes);
    assert!(
        datapacks
            .advancement_definitions
            .load()
            .json("minecraft:recipe", "example:entry")
            .is_none()
    );
    recipes.clear();
    assert!(
        !datapacks
            .advancement_definitions
            .load()
            .contains_registry_entry("minecraft:recipe", &Identifier::parse("example:entry")?)
    );
    datapacks.remove_loot_table("example:reward");
    assert!(datapacks.get_loot_table("example:reward").is_none());
    assert!(
        !datapacks
            .advancement_definitions
            .load()
            .contains_registry_entry(
                "minecraft:loot_table",
                &Identifier::parse("example:reward")?
            )
    );
    assert!(
        datapacks
            .advancement_definitions
            .load()
            .json("minecraft:loot_table", "example:reward")
            .is_none()
    );
    Ok(())
}

#[test]
fn zip_registry_references_follow_frozen_runtime_ids() -> Result<(), Box<dyn std::error::Error>> {
    use crate::data::datapack::DatapackManager;
    use crate::server::recipe::RecipeManager;
    let world = tempfile::tempdir()?;
    let biome = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/datapack/data/minecraft/worldgen/biome/plains.json"),
    )?;
    pack(
        world.path(),
        "registry.zip",
        META,
        &[
            ("data/example/advancement/test.json", DEFINITION),
            ("data/example/worldgen/biome/kept.json", &biome),
        ],
    )?;
    let datapacks = DatapackManager::new();
    let recipes = RecipeManager::new();
    let enabled = ["file/registry.zip".to_owned()];
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    let raw_id = datapacks
        .get_dynamic_registry_raw_id("minecraft:worldgen/biome", "example:kept")
        .ok_or("ZIP biome was not registered")?;
    let _ = datapacks
        .dynamic_registry_manager
        .get_synced_registries_for_client();
    let previous = datapacks.advancement_definitions.load_full();
    let new_reference = r#"{"criteria":{"a":{"trigger":"location","conditions":{"player":{"type":"entity_properties","entity":"this","predicate":{"minecraft:location":{"biomes":"example:new"}}}}}}}"#;
    pack(
        world.path(),
        "registry.zip",
        META,
        &[
            ("data/example/advancement/test.json", new_reference),
            ("data/example/worldgen/biome/new.json", &biome),
        ],
    )?;
    assert!(
        datapacks
            .load_all(world.path(), &enabled, &recipes)
            .is_err()
    );
    assert!(Arc::ptr_eq(
        &previous,
        &datapacks.advancement_definitions.load_full()
    ));
    let retained_reference = new_reference.replace("example:new", "example:kept");
    pack(
        world.path(),
        "registry.zip",
        META,
        &[("data/example/advancement/test.json", &retained_reference)],
    )?;
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    assert_eq!(
        datapacks.get_dynamic_registry_raw_id("minecraft:worldgen/biome", "example:kept"),
        Some(raw_id)
    );
    assert!(
        datapacks
            .get_dynamic_registry_raw_id("minecraft:worldgen/biome", "example:new")
            .is_none()
    );
    assert!(
        datapacks
            .advancement_definitions
            .load()
            .contains_registry_entry(
                "minecraft:worldgen/biome",
                &Identifier::parse("example:kept")?
            )
    );
    Ok(())
}

fn pack(
    world: &Path,
    name: &str,
    metadata: &str,
    entries: &[(&str, &str)],
) -> Result<(), Box<dyn std::error::Error>> {
    let root = world.join("datapacks").join(name);
    fs::create_dir_all(root.parent().ok_or("missing pack directory")?)?;
    if Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        let mut writer = zip::ZipWriter::new(fs::File::create(root)?);
        let options = zip::write::SimpleFileOptions::default();
        writer.start_file("pack.mcmeta", options)?;
        writer.write_all(metadata.as_bytes())?;
        for (name, content) in entries {
            writer.start_file(*name, options)?;
            writer.write_all(content.as_bytes())?;
        }
        writer.finish()?;
    } else {
        fs::create_dir_all(&root)?;
        fs::write(root.join("pack.mcmeta"), metadata)?;
        for (name, content) in entries {
            let path = root.join(name);
            fs::create_dir_all(path.parent().ok_or("missing resource parent")?)?;
            fs::write(path, content)?;
        }
    }
    Ok(())
}

#[test]
fn filter_namespaces_and_paths_are_combined_independently() -> Result<(), Box<dyn std::error::Error>>
{
    let world = tempfile::tempdir()?;
    pack(
        world.path(),
        "low",
        META,
        &[("data/test/advancement/a.json", DEFINITION)],
    )?;
    let metadata = r#"{"pack":{"description":"test","min_format":129,"max_format":129},
        "filter":{"block":[
            {"namespace":"other","path":"advancement/a.json"},
            {"namespace":"test","path":"advancement/b.json"}
        ]}}"#;
    pack(world.path(), "filter", metadata, &[])?;
    let snapshot = prepare(
        world.path(),
        &["file/low".to_owned(), "file/filter".to_owned()],
    )?;
    assert!(snapshot.definitions.is_empty());
    Ok(())
}

#[test]
fn overridden_and_inactive_resource_bodies_are_not_read() -> Result<(), Box<dyn std::error::Error>>
{
    let world = tempfile::tempdir()?;
    pack(
        world.path(),
        "high",
        META,
        &[("data/test/advancement/a.json", DEFINITION)],
    )?;
    for name in ["low", "low.zip"] {
        pack(world.path(), name, META, &[])?;
        let root = world.path().join("datapacks").join(name);
        let paths = [
            "data/test/advancement/a.json",
            "inactive/data/test/advancement/b.json",
        ];
        if Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            let mut writer = zip::ZipWriter::new(fs::File::create(root)?);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("pack.mcmeta", options)?;
            writer.write_all(META.as_bytes())?;
            for path in paths {
                writer.start_file(path, options)?;
                writer.write_all(&[0xff])?;
            }
            writer.finish()?;
        } else {
            for path in paths {
                let path = root.join(path);
                fs::create_dir_all(path.parent().ok_or("missing resource parent")?)?;
                fs::write(path, [0xff])?;
            }
        }
        let snapshot = prepare(
            world.path(),
            &[format!("file/{name}"), "file/high".to_owned()],
        )?;
        assert_eq!(snapshot.definitions.len(), 1);
    }
    Ok(())
}

#[test]
fn resource_priority_namespaces_and_invalid_winning_overrides()
-> Result<(), Box<dyn std::error::Error>> {
    let world = tempfile::tempdir()?;
    for high in ["high", "high.zip"] {
        pack(
            world.path(),
            "low",
            META,
            &[
                ("data/example/advancement/nested/test.json", DEFINITION),
                ("data/other/advancement/nested/test.json", DEFINITION),
                ("data/Bad/advancement/invalid.json", DEFINITION),
                ("data/example/advancement/space name.json", DEFINITION),
                ("data/example/advancement/uppercase.JSON", DEFINITION),
                ("data/example/advancements/legacy.json", DEFINITION),
            ],
        )?;
        pack(
            world.path(),
            high,
            META,
            &[("data/example/advancement/nested/test.json", REPLACEMENT)],
        )?;
        let enabled = ["file/low".to_owned(), format!("file/{high}")];
        let snapshot = prepare(world.path(), &enabled)?;
        assert_eq!(snapshot.definitions.len(), 2);
        let id = Identifier::parse("example:nested/test")?;
        assert!(snapshot.definitions[&id].criteria.contains_key("b"));
        let reversed = prepare(world.path(), &[enabled[1].clone(), enabled[0].clone()])?;
        assert!(reversed.definitions[&id].criteria.contains_key("a"));
        assert!(prepare(world.path(), &[])?.definitions.is_empty());

        for invalid in [
            "{",
            r#"{"criteria":{}}"#,
            r#"{"criteria":{"a":{"trigger":"example:unknown"}}}"#,
        ] {
            pack(
                world.path(),
                high,
                META,
                &[("data/example/advancement/nested/test.json", invalid)],
            )?;
            let error = prepare(world.path(), &enabled)
                .err()
                .ok_or("accepted invalid winning resource")?;
            assert!(
                error.contains(high) && error.contains("example:nested/test"),
                "{error}"
            );
        }
    }
    Ok(())
}

#[test]
fn filters_and_applicable_overlays_select_resources_before_decoding()
-> Result<(), Box<dyn std::error::Error>> {
    let world = tempfile::tempdir()?;
    pack(
        world.path(),
        "base",
        META,
        &[
            ("data/example/advancement/blocked.json", "invalid"),
            ("data/other/advancement/blocked.json", DEFINITION),
        ],
    )?;
    let metadata = r#"{
        "pack":{"description":"test","min_format":[129,0],"max_format":[129,0]},
        "filter":{"block":[{"namespace":"example","path":"advancement/blocked\\.json"}]},
        "overlays":{"entries":[
            {"directory":"active","min_format":[129,0],"max_format":[129,0]},
            {"directory":"inactive","min_format":[128,0],"max_format":[128,0]}
        ]}
    }"#;
    for name in ["overlays", "overlays.zip"] {
        pack(
            world.path(),
            name,
            metadata,
            &[
                ("data/example/advancement/replaced.json", "invalid"),
                ("active/data/example/advancement/replaced.json", REPLACEMENT),
                ("inactive/data/example/advancement/replaced.json", "invalid"),
            ],
        )?;
        let snapshot = prepare(
            world.path(),
            &["file/base".to_owned(), format!("file/{name}")],
        )?;
        assert_eq!(snapshot.definitions.len(), 2);
        assert!(
            !snapshot
                .definitions
                .contains_key(&Identifier::parse("example:blocked")?)
        );
        assert!(
            snapshot.definitions[&Identifier::parse("example:replaced")?]
                .criteria
                .contains_key("b")
        );
    }
    Ok(())
}

#[test]
fn reload_publishes_complete_snapshots_and_rebinds_existing_player_state()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::data::advancement_data::AdvancementManager;
    use crate::entity::player::advancement::PlayerAdvancement;
    let world = tempfile::tempdir()?;
    let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
    let mut datapacks = super::super::DatapackManager::new();
    datapacks.advancement_definitions = manager.definitions.clone();
    let recipes = crate::server::recipe::RecipeManager::new();
    let enabled = ["file/custom".to_owned()];
    pack(
        world.path(),
        "custom",
        META,
        &[("data/example/advancement/test.json", DEFINITION)],
    )?;
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    let id = Identifier::parse("example:test")?;
    let original = manager.get(&id).ok_or("missing loaded definition")?;
    let mut player = PlayerAdvancement::new(manager.clone(), uuid::Uuid::new_v4());
    assert!(player.award_definition(&original, "a").awarded());
    assert!(player.progress.map[&id].is_done());

    let previous = manager.definitions.load_full();
    pack(
        world.path(),
        "custom",
        META,
        &[("data/example/advancement/test.json", "invalid")],
    )?;
    assert!(
        datapacks
            .load_all(world.path(), &enabled, &recipes)
            .is_err()
    );
    assert!(Arc::ptr_eq(&previous, &manager.definitions.load_full()));
    assert!(player.progress.map[&id].is_done());

    pack(
        world.path(),
        "custom",
        META,
        &[
            ("data/example/advancement/test.json", REPLACEMENT),
            ("data/example/advancement/added.json", DEFINITION),
        ],
    )?;
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    player.rebind(manager.definitions.load_full());
    assert!(player.is_first_packet);
    assert!(!player.progress.map[&id].is_done());
    assert!(
        player.active_listeners["minecraft:tick"]
            .iter()
            .any(|listener| listener.advancement.id == id)
    );
    assert!(manager.get(&Identifier::parse("example:added")?).is_some());

    fs::remove_file(
        world
            .path()
            .join("datapacks/custom/data/example/advancement/test.json"),
    )?;
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    player.rebind(manager.definitions.load_full());
    assert!(manager.get(&id).is_none());
    assert!(!player.progress.map.contains_key(&id));
    assert!(
        !player
            .active_listeners
            .values()
            .flat_map(|listeners| listeners.iter())
            .any(|listener| listener.advancement.id == id)
    );
    Ok(())
}

#[test]
fn reload_changes_parent_and_requirements_without_reawarding_criteria()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::data::advancement_data::AdvancementManager;
    let world = tempfile::tempdir()?;
    let manager = Arc::new(AdvancementManager::new(world.path(), true, false)?);
    let mut datapacks = super::super::DatapackManager::new();
    datapacks.advancement_definitions = manager.definitions.clone();
    let recipes = crate::server::recipe::RecipeManager::new();
    let enabled = ["file/custom".to_owned()];
    let id = Identifier::parse("example:child")?;
    let path = "data/example/advancement/child.json";
    pack(
        world.path(),
        "custom",
        META,
        &[
            ("data/example/advancement/parent.json", DEFINITION),
            (
                path,
                r#"{"criteria":{"a":{"trigger":"impossible"},"b":{"trigger":"impossible"}}}"#,
            ),
        ],
    )?;
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    let mut player = manager.clone().new_player_advancement(uuid::Uuid::new_v4());
    let original = manager.get(&id).ok_or("missing child")?;
    assert!(player.award_definition(&original, "a").awarded());
    assert!(!player.progress.map[&id].is_done());
    let timestamp = player.progress.map[&id].criteria["a"].0;
    pack(
        world.path(),
        "custom",
        META,
        &[(
            path,
            r#"{"parent":"example:parent","criteria":{"a":{"trigger":"impossible"},"b":{"trigger":"impossible"}},"requirements":[["a","b"]]}"#,
        )],
    )?;
    datapacks.load_all(world.path(), &enabled, &recipes)?;
    player.rebind(manager.definitions.load_full());
    let replacement = manager.get(&id).ok_or("missing replacement")?;
    assert_eq!(
        replacement.parent,
        Some(Identifier::parse("example:parent")?)
    );
    assert!(player.progress.map[&id].is_done());
    assert_eq!(player.progress.map[&id].criteria["a"].0, timestamp);
    assert!(!player.progress.map[&id].is_criterion_done("b"));
    assert!(!player.award_definition(&replacement, "a").awarded());
    assert!(
        !player
            .active_listeners
            .values()
            .flat_map(|listeners| listeners.iter())
            .any(|listener| listener.advancement.id == id)
    );
    assert!(player.revoke_definition(&replacement, "a"));
    assert!(!player.progress.map[&id].is_done());
    assert_eq!(
        player.active_listeners["minecraft:impossible"]
            .iter()
            .filter(|listener| listener.advancement.id == id)
            .count(),
        2
    );
    Ok(())
}

#[test]
fn builtin_advancements_have_no_unsupported_conditions() -> Result<(), Box<dyn std::error::Error>> {
    let snapshot = prepare(std::path::Path::new("."), &["vanilla".to_owned()])?;
    let unsupported: Vec<_> = snapshot
        .definitions
        .values()
        .flat_map(|definition| {
            definition
                .criteria
                .iter()
                .filter(|&(_, criterion)| !criterion.conditions().is_supported())
                .map(|(name, criterion)| {
                    format!(
                        "{} criteria.{name}: {}",
                        definition.id,
                        criterion.conditions().unsupported_paths().join(", ")
                    )
                })
        })
        .collect();
    assert!(unsupported.is_empty(), "{unsupported:#?}");
    Ok(())
}

#[test]
fn legacy_registry_alias_uses_canonical_registry() -> Result<(), Box<dyn std::error::Error>> {
    let (registry, id) = resource_identity(&Identifier::parse("example:instruments/horn.json")?)?
        .ok_or("missing identity")?;
    assert_eq!(registry, "minecraft:instrument");
    assert_eq!(id.to_string(), "example:horn");
    Ok(())
}

#[test]
fn unresolved_runtime_modifier_reference_fails_explicitly() -> Result<(), Box<dyn std::error::Error>>
{
    let world = tempfile::tempdir()?;
    pack(
        world.path(),
        "modifiers",
        META,
        &[
            (
                "data/example/item_modifier/boost.json",
                r#"{"type":"minecraft:discard"}"#,
            ),
            (
                "data/example/loot_table/reward.json",
                r#"{"pools":[{"rolls":1,"entries":[{"type":"item","name":"minecraft:diamond","modifier":"example:boost"}]}]}"#,
            ),
        ],
    )?;
    let result = prepare(world.path(), &["file/modifiers".to_owned()]);
    let error = result.err().ok_or("runtime modifier silently ignored")?;
    assert!(
        error.contains("cannot be represented at runtime"),
        "{error}"
    );
    Ok(())
}
