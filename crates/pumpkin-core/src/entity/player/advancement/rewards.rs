use crate::command::CommandSender;
use crate::data::datapack::resource_snapshot::ResourceSnapshot;
use crate::entity::player::Player;
use crate::world::loot::{
    LootContextParameters, generate_dynamic_loot_with_context, generate_loot_from_handle,
    get_loot_table,
};
use pumpkin_data::advancement_definition::{AdvancementDefinition, LootRewards};
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_util::identifier::Identifier;
use pumpkin_util::loot_table::parser::parse_loot_table_with_references;
use pumpkin_util::random::RandomImpl;
use serde_json::Value;
use std::sync::Arc;

pub(super) fn grant(
    player: &Arc<Player>,
    advancement: &AdvancementDefinition,
    resources: &ResourceSnapshot,
) {
    let rewards = &advancement.rewards;
    player.add_experience_points(rewards.experience);
    let world = player.world();
    let origin = player.position();
    let params = LootContextParameters {
        world: Some(&world),
        loot_tables: Some(&resources.loot_tables),
        predicates: Some(&resources.predicates),
        this_entity: Some(player.as_ref()),
        position: Some(origin),
        ..Default::default()
    };
    let mut inventory_changed = false;
    let mut grant_table = |table: &Value| {
        let seed = world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_i64();
        let loot = table.as_str().map_or_else(
            || {
                parse_loot_table_with_references(&table.to_string())
                    .map(|table| generate_dynamic_loot_with_context(&table, seed, &params))
            },
            |key| {
                let key =
                    Identifier::parse(key).map_or_else(|_| key.to_owned(), |id| id.to_string());
                resources.loot_tables.get(&key).map_or_else(
                    || {
                        get_loot_table(&key)
                            .map(|table| generate_loot_from_handle(&table, seed, &params))
                    },
                    |table| Some(generate_dynamic_loot_with_context(table, seed, &params)),
                )
            },
        );
        let Some(loot) = loot else {
            tracing::warn!("Couldn't resolve loot reward for {}", advancement.id);
            return;
        };
        for mut stack in loot {
            if player.inventory.insert_stack_anywhere(&mut stack) {
                let pitch = {
                    let mut random = world
                        .random
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    ((random.next_f32() - random.next_f32()) * 0.7 + 1.0) * 2.0
                };
                world.play_sound_fine(
                    Sound::EntityItemPickup,
                    SoundCategory::Players,
                    &origin,
                    0.2,
                    pitch,
                );
                inventory_changed = true;
            }
            if !stack.is_empty() {
                player.drop_advancement_reward(stack);
            }
        }
    };
    match &rewards.loot {
        LootRewards::Entries(tables) => tables.iter().for_each(&mut grant_table),
        LootRewards::Inline(table) => {
            grant_table(&Value::Object(table.clone().into_iter().collect()));
        }
        LootRewards::Reference(key) => grant_table(&Value::String(key.clone())),
    }
    if inventory_changed {
        player.sync_inventory_to_client();
    }
    if !rewards.recipes.is_empty() {
        player.award_recipes_in_snapshot(rewards.recipes.iter().cloned(), resources);
    }
    if let Some(function) = &rewards.function
        && let Some(server) = world.server.upgrade()
    {
        // Dummy supplies permission level two while the source retains the player's entity.
        let source = player
            .get_command_source(&server)
            .with_output(CommandSender::Dummy)
            .with_silent();
        let _ = crate::data::datapack::DatapackManager::execute_function_in_snapshot(
            &server,
            &source,
            &function.to_string(),
            resources,
        );
    }
}

#[cfg(test)]
#[tokio::test]
#[expect(
    clippy::await_holding_lock,
    reason = "the advancements guard is dropped before the server shutdown await"
)]
async fn matching_advancements_finish_rewards_before_the_next_award()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::advancement_definition::AdvancementDefinitions;
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "AdvancementOrder")?;
    let first_id = Identifier::parse("example:a")?;
    // The command registry resolves vanilla IDs, while the rebound state controls progress.
    let second_id = Identifier::vanilla_static("story/root");
    let first = Arc::new(AdvancementDefinition::decode(
        first_id.clone(),
        r#"{
            "criteria": {"tick": {"trigger": "tick"}},
            "rewards": {"function": "example:revoke_second"}
        }"#,
    )?);
    let second = Arc::new(AdvancementDefinition::decode(
        second_id.clone(),
        r#"{"criteria":{"tick":{"trigger":"tick"}}}"#,
    )?);
    let mut resources = ResourceSnapshot::from(AdvancementDefinitions::new(
        [(first_id.clone(), first), (second_id.clone(), second)].into(),
    ));
    Arc::make_mut(&mut resources.functions).insert(
        "example:revoke_second".to_owned(),
        Arc::from([format!("advancement revoke @s only {second_id}")]),
    );
    let mut state = player
        .advancements
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.set_player(&player);
    state.rebind(Arc::new(resources));
    drop(state);

    player.trigger_criterion_event("minecraft:tick", |_| true);

    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map[&second_id]
            .is_done()
    );
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn smithing_and_stonecutting_report_selected_recipe_and_original_inputs()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, dimension::Dimension, item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::{
        inventory::Inventory, screen_handler::ScreenHandler,
        smithing_table_screen_handler::SmithingTableScreenHandler,
        stonecutter_screen_handler::StonecutterScreenHandler,
    };

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "RecipeInputs")?;
    let id = Identifier::parse("test:recipe_inputs")?;
    let definition = Arc::new(AdvancementDefinition::decode(
        id.clone(),
        r#"{"criteria":{
        "smithing":{"trigger":"recipe_crafted","conditions":{"recipes":"netherite_sword_smithing","ingredients":[{"items":"diamond_sword"}]}},
        "stonecutting":{"trigger":"recipe_crafted","conditions":{"recipes":"stone_bricks_from_stone_stonecutting","ingredients":[{"items":"stone"}]}}
    }}"#,
    )?);
    {
        let mut state = player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.set_player(&player);
        state.rebind(Arc::new(
            AdvancementDefinitions::new([(id.clone(), definition)].into()).into(),
        ));
    };
    let smithing = SmithingTableScreenHandler::new(1, &player.inventory, None);
    for (slot, item) in [
        &Item::NETHERITE_UPGRADE_SMITHING_TEMPLATE,
        &Item::DIAMOND_SWORD,
        &Item::NETHERITE_INGOT,
    ]
    .into_iter()
    .enumerate()
    {
        smithing
            .input_inventory
            .set_stack(slot, ItemStack::new(1, item));
    }
    smithing.update_output();
    let result = smithing.output_inventory.get_stack(0);
    assert_eq!(result.item, &Item::NETHERITE_SWORD);
    smithing.get_behaviour().slots[3].on_take_item(player.as_ref(), &result);
    player.check_inventory_advancements();
    let stonecutter = StonecutterScreenHandler::new(2, &player.inventory, None);
    let input = ItemStack::new(1, &Item::STONE);
    stonecutter.input_inventory.set_stack(0, input.clone());
    let index = stonecutter
        .get_available_recipes(&input)
        .iter()
        .position(|recipe| recipe.recipe_id == "minecraft:stone_bricks_from_stone_stonecutting")
        .ok_or("Missing stonecutting recipe")?;
    stonecutter.set_selected_recipe(u8::try_from(index)?);
    let result = stonecutter.output_inventory.get_stack(0);
    assert_eq!(result.item, &Item::STONE_BRICKS);
    stonecutter.get_behaviour().slots[1].on_take_item(player.as_ref(), &result);
    player.check_inventory_advancements();
    assert!(
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map[&id]
            .is_done()
    );
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[expect(
    clippy::too_many_lines,
    reason = "Exercise reward delivery and repeated triggers in one scenario"
)]
async fn inventory_and_consumption_complete_advancement_and_reward_once()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::data::datapack::definition_codec::DefinitionCodecContext;
    use crate::entity::EntityBase;
    use crate::entity::ai::test_support;
    use pumpkin_data::{
        advancement_definition::AdvancementDefinitions, data_component_impl::DamageImpl,
        dimension::Dimension, item::Item, item_stack::ItemStack,
    };
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "RewardTest")?;
    player.on_screen_handler_opened(&player.player_screen_handler);
    let id = Identifier::parse("example:test_reward")?;
    let definition = Arc::new(DefinitionCodecContext::new()?.decode_advancement(
        id.clone(),
        r#"{
            "criteria": {
                "damaged": {"trigger":"inventory_changed","conditions":{"slots":{"full":{"min":1}},"items":[
                    {"items":"iron_sword","predicates":{"minecraft:damage":{"damage":2,"durability":{"min":1}}}}
                ]}},
                "ate": {"trigger":"consume_item","conditions":{"item":{"items":"apple","count":2}}},
                "alternate": {"trigger":"impossible"}
            },
            "requirements":[["damaged","alternate"],["ate"]],
            "rewards":{"experience":3,"recipes":["minecraft:stick"],"function":"example:award",
                       "loot":{"pools":[{"rolls":1,"entries":[{"type":"item","name":"minecraft:diamond"}]}]}}
        }"#,
    )?);
    let recipe_id = Identifier::parse("example:recipe_learned")?;
    let recipe_criterion = Arc::new(AdvancementDefinition::decode(
        recipe_id.clone(),
        r#"{"criteria":{"learned":{"trigger":"recipe_unlocked","conditions":{"recipes":"minecraft:stick"}}}}"#,
    )?);
    let publish = || {
        let mut snapshot = ResourceSnapshot::from(AdvancementDefinitions::new(
            [
                (id.clone(), definition.clone()),
                (recipe_id.clone(), recipe_criterion.clone()),
            ]
            .into(),
        ));
        snapshot.insert_runtime_entry("minecraft:recipe", Identifier::vanilla_static("stick"));
        Arc::make_mut(&mut snapshot.functions).insert(
            "example:award".to_owned(),
            Arc::from(["experience add @s 2 points".to_owned()]),
        );
        Arc::new(snapshot)
    };
    let with_state = |run: &mut dyn FnMut(&mut super::PlayerAdvancement)| {
        run(&mut player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner));
    };
    let mut sword = ItemStack::new(1, &Item::IRON_SWORD);
    sword.set_data_component(DamageImpl { damage: 2 });
    player.inventory.set_held_item(sword.clone());
    player.sync_inventory_to_client();
    player.check_inventory_advancements();
    with_state(&mut |state| {
        state.set_player(&player);
        state.rebind(publish());
    });

    // A changed stack of apples must not match the sword that was already present.
    player
        .inventory
        .set_stack_in_hand(Hand::Left, ItemStack::new(2, &Item::APPLE));
    player.sync_inventory_to_client();
    player.check_inventory_advancements();
    with_state(&mut |state| assert!(!state.progress.map.contains_key(&id)));

    player
        .inventory
        .set_held_item(ItemStack::new(1, &Item::IRON_SWORD));
    player.sync_inventory_to_client();
    player.check_inventory_advancements();
    with_state(&mut |state| assert!(!state.progress.map.contains_key(&id)));
    player.inventory.set_held_item(sword);
    player.sync_inventory_to_client();
    player.check_inventory_advancements();
    with_state(&mut |state| {
        assert!(state.progress.map[&id].is_criterion_done("damaged"));
        assert!(!state.progress.map[&id].is_done());
        state.rebind(publish());
    });
    assert_eq!(player.get_total_experience(), 0);

    for count in [1, 2, 2] {
        let stack = ItemStack::new(count, &Item::APPLE);
        player
            .inventory
            .set_stack_in_hand(Hand::Left, stack.clone());
        player.living_entity.set_active_hand(Hand::Left, stack, 1);
        player.living_entity.tick(player.as_ref(), &server);
        assert_eq!(
            player.get_total_experience(),
            if count == 1 { 0 } else { 5 }
        );
    }

    with_state(&mut |state| {
        assert!(state.progress.map[&id].is_done());
        assert!(state.progress.map[&recipe_id].is_done());
    });
    assert_eq!(player.inventory.count_item(&Item::DIAMOND), 1);
    assert_eq!(
        player.award_recipes(std::iter::once(Identifier::vanilla_static("stick"))),
        0
    );
    let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
    player.write_recipe_book(&mut nbt);
    assert_eq!(
        player.revoke_recipes(std::iter::once(Identifier::vanilla_static("stick"))),
        1
    );
    player.read_recipe_book(&nbt);
    assert!(player.knows_recipe("minecraft:stick"));
    server.stop();
    server.shutdown().await;
    Ok(())
}
