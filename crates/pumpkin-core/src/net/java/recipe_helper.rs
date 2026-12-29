use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::crafting::recipe_provider::IngredientRef;

fn collect_inventory_buckets(stacks: impl Iterator<Item = ItemStack>) -> Vec<(ItemStack, u8, u32)> {
    let mut available: Vec<(ItemStack, u8, u32)> = Vec::new();
    for stack in stacks {
        if !stack.is_empty() {
            let max_stack = stack.get_max_stack_size();
            if let Some(e) = available
                .iter_mut()
                .find(|(s, ms, _)| s.are_items_and_components_equal(&stack) && *ms == max_stack)
            {
                e.2 += u32::from(stack.item_count);
            } else {
                let count = u32::from(stack.item_count);
                available.push((stack, max_stack, count));
            }
        }
    }
    available
}

/// Check space for the displaced grid before taking any ingredients.
#[must_use]
pub fn can_clear_grid(grid: &[ItemStack], inventory: &[ItemStack]) -> bool {
    let mut free = inventory.iter().filter(|stack| stack.is_empty()).count();
    for (item, max, count) in collect_inventory_buckets(grid.iter().cloned()) {
        let space: u32 = inventory
            .iter()
            .filter(|s| !s.is_empty() && s.are_items_and_components_equal(&item))
            .map(|s| u32::from(max.saturating_sub(s.item_count)))
            .sum();
        if max == 0 {
            return false;
        }
        let slots = count.saturating_sub(space).div_ceil(u32::from(max)) as usize;
        if slots > free {
            return false;
        }
        free -= slots;
    }
    true
}

fn assign_ingredients_recursive(
    order: &[usize],
    pos: usize,
    ingredients: &[IngredientRef<'_>],
    amount: u32,
    budget: &mut [(ItemStack, u8, u32)],
    chosen: &mut [usize],
) -> bool {
    if pos == order.len() {
        return true;
    }
    let ing_idx = order[pos];
    let ing = &ingredients[ing_idx];
    for bucket_idx in 0..budget.len() {
        if budget[bucket_idx].2 >= amount
            && u32::from(budget[bucket_idx].1) >= amount
            && ing.match_stack(&budget[bucket_idx].0)
        {
            budget[bucket_idx].2 -= amount;
            chosen[ing_idx] = bucket_idx;
            if assign_ingredients_recursive(order, pos + 1, ingredients, amount, budget, chosen) {
                return true;
            }
            budget[bucket_idx].2 += amount;
        }
    }
    false
}

/// Choose compatible stacks for the entire grid before moving any items.
pub fn plan_recipe_assignment(
    ingredients: &[IngredientRef<'_>],
    grid: &mut [ItemStack],
    inventory: &mut [ItemStack],
    requested: Option<u8>,
) -> Option<Vec<ItemStack>> {
    if ingredients.is_empty() {
        return None;
    }
    let available = collect_inventory_buckets(grid.iter().chain(inventory.iter()).cloned());
    let mut order: Vec<_> = (0..ingredients.len()).collect();
    order.sort_by_key(|&i| {
        available
            .iter()
            .filter(|(stack, _, _)| ingredients[i].match_stack(stack))
            .count()
    });
    let max_count = available.iter().map(|(_, max, _)| *max).max()?;
    let mut chosen = vec![0usize; ingredients.len()];
    let mut budget = available.clone();
    let amount = (requested.unwrap_or(1)..=requested.unwrap_or(max_count))
        .rev()
        .find(|&amount| {
            for (bucket, original) in budget.iter_mut().zip(&available) {
                bucket.2 = original.2;
            }
            assign_ingredients_recursive(
                &order,
                0,
                ingredients,
                u32::from(amount),
                &mut budget,
                &mut chosen,
            )
        })?;
    let mut placed = Vec::with_capacity(chosen.len());
    for index in chosen {
        let prototype = &available[index].0;
        let mut needed = amount;
        for stack in grid.iter_mut().chain(inventory.iter_mut()) {
            if !stack.is_empty() && stack.are_items_and_components_equal(prototype) {
                let taken = needed.min(stack.item_count);
                stack.decrement(taken);
                needed -= taken;
                if needed == 0 {
                    break;
                }
            }
        }
        placed.push(prototype.copy_with_count(amount));
    }
    Some(placed)
}
