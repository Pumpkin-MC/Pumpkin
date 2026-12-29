#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    #[allow(clippy::too_many_lines)]
    pub fn handle_place_recipe(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
        packet: &SPlaceRecipe,
    ) {
        use crate::net::java::recipe_helper::{can_clear_grid, plan_recipe_assignment};
        use crate::server::recipe::DynamicRecipe;
        use pumpkin_data::recipes::{
            CookingRecipeType, CraftingRecipeTypes, RECIPES_COOKING, RECIPES_CRAFTING,
        };
        use pumpkin_data::screen::WindowType;
        use pumpkin_inventory::{
            Inventory,
            crafting::crafting_screen_handler::ResultSlot,
            crafting::recipe_provider::{IngredientRef, RecipeProvider},
            transaction::begin_interaction,
        };

        let target_id = packet.recipe_display_id.0 as usize;
        let use_max = packet.use_max_items;

        let screen_handler_arc = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let view_id = player.active_view_id();
        let (window_type, grid_width, crafting_inv) = {
            let handler = screen_handler_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if view_id == 0
                || handler.get_behaviour().view_id != view_id
                || i32::from(handler.sync_id()) != i32::from(packet.container_id)
                || player.is_spectator()
                || !handler.can_use(player.as_ref())
                || handler
                    .as_any()
                    .is::<crate::plugin::api::gui::PluginScreenHandler>()
            {
                return;
            }
            let win_type = handler.window_type();
            match win_type {
                Some(WindowType::Crafting) => (
                    win_type,
                    3usize,
                    handler.get_behaviour().slots[1].get_inventory(),
                ),
                None => (
                    win_type,
                    2usize,
                    handler.get_behaviour().slots[1].get_inventory(),
                ),
                Some(WindowType::Furnace | WindowType::BlastFurnace | WindowType::Smoker) => (
                    win_type,
                    1usize,
                    handler.get_behaviour().slots[0].get_inventory(),
                ),
                _ => return,
            }
        };

        // Count crafting display IDs.
        let crafting_display_count = RECIPES_CRAFTING
            .iter()
            .filter(|r| r.is_recipe_book_displayable())
            .count();
        let cooking_display_count = RECIPES_COOKING.len();
        let all_dynamic_recipes = server.recipe_manager.get_dynamic_recipes();

        let dynamic_recipe = target_id
            .checked_sub(crafting_display_count + cooking_display_count)
            .and_then(|offset| {
                pumpkin_protocol::java::client::play::resolve_dynamic_recipe_by_display_offset(
                    &all_dynamic_recipes,
                    offset,
                )
            });
        let recipe_id;
        let is_cooking_window = matches!(
            window_type,
            Some(WindowType::Furnace | WindowType::BlastFurnace | WindowType::Smoker)
        );
        let grid_size = if is_cooking_window {
            1
        } else {
            grid_width * grid_width
        };
        let mut ingredient_slots: Vec<Option<IngredientRef<'_>>> = vec![None; grid_size];

        if is_cooking_window {
            if target_id < crafting_display_count {
                return;
            }
            if target_id < crafting_display_count + cooking_display_count {
                let cooking_recipe = &RECIPES_COOKING[target_id - crafting_display_count];
                recipe_id = cooking_recipe.recipe_id();
                let ingredient = match (window_type, cooking_recipe) {
                    (Some(WindowType::Furnace), CookingRecipeType::Smelting(r))
                    | (Some(WindowType::BlastFurnace), CookingRecipeType::Blasting(r))
                    | (Some(WindowType::Smoker), CookingRecipeType::Smoking(r)) => &r.ingredient,
                    _ => return,
                };
                ingredient_slots[0] = Some(IngredientRef::Vanilla(ingredient));
            } else {
                let Some(recipe) = dynamic_recipe else {
                    return;
                };
                let Some(id) = recipe.recipe_id() else { return };
                recipe_id = id;
                let DynamicRecipe::Cooking(cooking) = recipe else {
                    return;
                };
                let ingredient = match (window_type, cooking) {
                    (
                        Some(WindowType::Furnace),
                        pumpkin_protocol::codec::recipe::OwnedCookingRecipeType::Smelting(r),
                    )
                    | (
                        Some(WindowType::BlastFurnace),
                        pumpkin_protocol::codec::recipe::OwnedCookingRecipeType::Blasting(r),
                    )
                    | (
                        Some(WindowType::Smoker),
                        pumpkin_protocol::codec::recipe::OwnedCookingRecipeType::Smoking(r),
                    ) => &r.ingredient,
                    _ => return,
                };
                ingredient_slots[0] = Some(IngredientRef::Dynamic(ingredient));
            }
        } else if target_id < crafting_display_count {
            // Crafting recipe
            let mut counter = 0usize;
            let recipe = RECIPES_CRAFTING.iter().find(|r| {
                if !r.is_recipe_book_displayable() {
                    return false;
                }
                let found = counter == target_id;
                counter += 1;
                found
            });
            let Some(recipe) = recipe else { return };
            recipe_id = recipe.recipe_id();
            match recipe {
                CraftingRecipeTypes::CraftingShaped { pattern, key, .. } => {
                    if pattern.len() > grid_width
                        || pattern.iter().any(|row| row.chars().count() > grid_width)
                    {
                        return;
                    }
                    for (row, row_str) in pattern.iter().enumerate() {
                        for (col, ch) in row_str.chars().enumerate() {
                            if ch != ' '
                                && let Some(ing) =
                                    key.iter().find_map(|(k, v)| (*k == ch).then_some(v))
                                && row * grid_width + col < grid_size
                            {
                                ingredient_slots[row * grid_width + col] =
                                    Some(IngredientRef::Vanilla(ing));
                            }
                        }
                    }
                }
                CraftingRecipeTypes::CraftingShapeless { ingredients, .. } => {
                    if ingredients.len() > grid_size {
                        return;
                    }
                    for (i, ing) in ingredients.iter().enumerate() {
                        ingredient_slots[i] = Some(IngredientRef::Vanilla(ing));
                    }
                }
                CraftingRecipeTypes::CraftingTransmute {
                    input,
                    material,
                    material_count,
                    ..
                } => {
                    let needed_materials = usize::from(material_count.0.max(1));
                    if grid_size > needed_materials {
                        ingredient_slots[0] = Some(IngredientRef::Vanilla(input));
                        for slot in ingredient_slots.iter_mut().skip(1).take(needed_materials) {
                            *slot = Some(IngredientRef::Vanilla(material));
                        }
                    }
                }
                _ => return,
            }
        } else {
            if target_id < crafting_display_count + cooking_display_count {
                return;
            }
            let Some(recipe) = dynamic_recipe else {
                return;
            };
            let Some(id) = recipe.recipe_id() else { return };
            recipe_id = id;
            let DynamicRecipe::Crafting(crafting) = recipe else {
                return;
            };

            match crafting {
                pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shaped {
                    pattern,
                    key,
                    ..
                } => {
                    if pattern.len() > grid_width
                        || pattern.iter().any(|row| row.chars().count() > grid_width)
                    {
                        return;
                    }
                    for (row, row_str) in pattern.iter().enumerate() {
                        for (col, ch) in row_str.chars().enumerate() {
                            if ch != ' '
                                && let Some((_, ing)) = key.iter().find(|(k, _)| *k == ch)
                                && row * grid_width + col < grid_size
                            {
                                ingredient_slots[row * grid_width + col] =
                                    Some(IngredientRef::Dynamic(ing));
                            }
                        }
                    }
                }

                pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shapeless {
                    ingredients,
                    ..
                } => {
                    if ingredients.len() > grid_size {
                        return;
                    }
                    for (i, ing) in ingredients.iter().enumerate() {
                        ingredient_slots[i] = Some(IngredientRef::Dynamic(ing));
                    }
                }
                pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Transmute {
                    input,
                    material,
                    ..
                } => {
                    if grid_size >= 2 {
                        ingredient_slots[0] = Some(IngredientRef::Dynamic(input));
                        ingredient_slots[1] = Some(IngredientRef::Dynamic(material));
                    }
                }
            }
        }

        let can_place = || {
            player.has_discovered_recipe(recipe_id)
                && dynamic_recipe.map_or_else(
                    || !server.recipe_manager.is_vanilla_recipe_disabled(recipe_id),
                    |recipe| {
                        crate::server::recipe::can_player_use_dynamic_recipe(recipe, server, player)
                    },
                )
        };
        if !can_place() {
            return;
        }

        let mut click_event = crate::plugin::api::events::player::player_recipe_book_click::PlayerRecipeBookClickEvent::new(
            player.clone(),
            format!("display_{}", packet.recipe_display_id.0),
            use_max,
        );
        click_event = server.plugin_manager.fire_blocking(server, click_event);
        if click_event.cancelled
            || !can_place()
            || (dynamic_recipe.is_some()
                && !Arc::ptr_eq(
                    &all_dynamic_recipes,
                    &server.recipe_manager.get_dynamic_recipes(),
                ))
        {
            return;
        }

        // A recipe listener may have replaced the menu, even with the same container ID.
        let Some(transition) = player.begin_screen_transition() else {
            return;
        };
        if player.active_view_id() != view_id
            || player.is_spectator()
            || !screen_handler_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .can_use(player.as_ref())
        {
            return;
        }
        let slot_inventories: [Arc<dyn Inventory>; 2] =
            [player.inventory.clone(), crafting_inv.clone()];
        let gates = begin_interaction(&slot_inventories);

        // Check if this exact recipe is already placed (determines stacking vs fresh fill).
        let recipe_matches = {
            let mut ok = true;
            for (idx, ing) in ingredient_slots.iter().enumerate() {
                let stack = crafting_inv.get_stack(idx);
                match ing {
                    None => {
                        if !stack.is_empty() {
                            ok = false;
                            break;
                        }
                    }
                    Some(ingredient) => {
                        if stack.is_empty() || !ingredient.match_stack(&stack) {
                            ok = false;
                            break;
                        }
                    }
                }
            }
            ok
        };

        // Read minimum count from occupied slots before clearing (needed for stacking).
        let current_min = if recipe_matches && !use_max {
            let mut min = u8::MAX;
            for (idx, ing) in ingredient_slots.iter().enumerate() {
                if ing.is_some() {
                    let stack = crafting_inv.get_stack(idx);
                    if !stack.is_empty() {
                        min = min.min(stack.item_count);
                    }
                }
            }
            if min == u8::MAX { 0 } else { min }
        } else {
            0
        };

        let mut grid: Vec<_> = (0..grid_size).map(|i| crafting_inv.get_stack(i)).collect();
        let active: Vec<_> = ingredient_slots.iter().flatten().copied().collect();
        let requested = (!use_max).then_some(current_min.saturating_add(1));
        let mut inventory = player
            .inventory
            .main_inventory
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !player.is_creative() && !can_clear_grid(&grid, &*inventory) {
            return;
        }
        let Some(planned) = plan_recipe_assignment(&active, &mut grid, &mut *inventory, requested)
        else {
            return;
        };
        drop(inventory);
        let mut overflow = Vec::new();
        for (i, mut stack) in grid.into_iter().enumerate() {
            crafting_inv.remove_stack(i);
            if !stack.is_empty() {
                player.inventory.insert_stack_anywhere(&mut stack);
                if !stack.is_empty() {
                    overflow.push(stack);
                }
            }
        }
        let slots = ingredient_slots
            .iter()
            .enumerate()
            .filter_map(|(i, ing)| ing.map(|_| i));
        for (idx, stack) in slots.zip(planned) {
            crafting_inv.set_stack(idx, stack);
        }
        let prep_craft = {
            let mut handler = screen_handler_arc
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !is_cooking_window && let Some(slot) = ResultSlot::from_handler(&*handler) {
                slot.refill_output();
            }
            // Grid listeners may rebuild the preview during synchronization.
            handler.send_content_updates();
            ResultSlot::from_handler(&*handler).and_then(|rs| {
                let current_view_id = handler.get_behaviour().view_id;
                let next = handler.get_behaviour().slots[0].get_cloned_stack();
                if next.is_empty() {
                    return None;
                }
                let matched = rs.match_recipe();
                let recipe_id = matched
                    .as_ref()
                    .and_then(|m| m.recipe_id.clone())
                    .unwrap_or_else(|| next.item.registry_key.to_string());
                let is_repair = matched.as_ref().is_some_and(|m| m.is_repair);
                let matrix = (0..rs.inventory.size())
                    .map(|idx| {
                        let s = rs.inventory.get_stack(idx);
                        (!s.is_empty()).then_some(s)
                    })
                    .collect();
                Some((
                    current_view_id,
                    recipe_id,
                    next,
                    matrix,
                    is_repair,
                    rs.preview_revision(),
                ))
            })
        };

        drop(gates);
        drop(transition);

        // Dropping can fire a statistic listener that disconnects the player.
        for stack in overflow {
            player.drop_item(stack);
        }

        if let Some((view_id, recipe_id, computed_result, matrix, is_repair, revision)) = prep_craft
        {
            let prep_event =
                crate::plugin::api::events::inventory::prepare_item_craft::PrepareItemCraftEvent::new(
                    player.clone(),
                    recipe_id,
                )
                .with_details(Some(computed_result.clone()), matrix, is_repair);
            let prep = server.plugin_manager.fire_blocking(server, prep_event);
            let final_result = if prep.cancelled { None } else { prep.result };
            let changed = final_result
                .as_ref()
                .is_none_or(|stack| !stack.is_same_stack(&computed_result));
            let post_event_stack = final_result.unwrap_or_else(|| ItemStack::EMPTY.clone());
            if changed && player.active_view_id() == view_id {
                let mut handler = screen_handler_arc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let inventories = handler.get_behaviour().inventories();
                let _gates = begin_interaction(&inventories);
                if handler.get_behaviour().view_id == view_id
                    && computed_result
                        .is_same_stack(&handler.get_behaviour().slots[0].get_cloned_stack())
                    && let Some(slot) = ResultSlot::from_handler(&*handler)
                    && slot.set_preview_result(revision, post_event_stack)
                {
                    handler.send_content_updates();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Arc, SPlaceRecipe, Server};
    use crate::{
        entity::ai::test_support,
        plugin::{
            BoxFuture, EventPriority, EventRwHandler,
            player::player_recipe_book_click::PlayerRecipeBookClickEvent,
        },
    };
    use pumpkin_data::{dimension::Dimension, item::Item, item_stack::ItemStack};
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recipe_click_rejects_reopened_grid() -> Result<(), Box<dyn std::error::Error>> {
        struct ReopenOnce(AtomicBool);
        impl EventRwHandler<PlayerRecipeBookClickEvent> for ReopenOnce {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerRecipeBookClickEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    if !self.0.swap(true, Ordering::Relaxed) {
                        assert!(event.player.open_ender_chest().is_some());
                        event.player.close_handled_screen();
                        event
                            .player
                            .player_screen_handler
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get_slot(1)
                            .set_stack(ItemStack::new(1, &Item::BEDROCK));
                    }
                })
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
        let listener = Arc::new(ReopenOnce(AtomicBool::new(false)));
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        let client = player.client.java().ok_or("missing Java client")?;
        let display = pumpkin_protocol::java::client::play::resolve_recipe_book_display_id(
            "minecraft:oak_planks",
            &[],
        )
        .ok_or("missing oak planks display")?;
        player
            .inventory
            .set_held_item(ItemStack::new(1, &Item::OAK_LOG));
        let mut packet = SPlaceRecipe {
            container_id: 0,
            recipe_display_id: display.into(),
            use_max_items: false,
        };
        let slot = player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_slot(1);
        client.handle_place_recipe(&server, &player, &packet);
        assert!(!listener.0.load(Ordering::Relaxed));

        assert!(slot.get_stack().is_empty());
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_player(&player);
        player.check_inventory_advancements();
        assert!(player.has_discovered_recipe("oak_planks"));
        assert!(!player.has_discovered_recipe("birch_planks"));
        packet.container_id = 1;
        client.handle_place_recipe(&server, &player, &packet);
        assert!(!listener.0.load(Ordering::Relaxed));

        packet.container_id = 0;
        client.handle_place_recipe(&server, &player, &packet);
        assert_eq!(slot.get_stack().item.id, Item::BEDROCK.id);
        client.handle_place_recipe(&server, &player, &packet);
        assert_eq!(slot.get_stack().item.id, Item::OAK_LOG.id);
        server.shutdown().await;
        Ok(())
    }
}
