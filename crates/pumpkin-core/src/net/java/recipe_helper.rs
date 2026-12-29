use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::recipes::RecipeIngredientTypes;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_protocol::codec::recipe::OwnedRecipeIngredient;

#[derive(Clone, Copy)]
pub enum GenericIngredient<'a> {
    Vanilla(&'a RecipeIngredientTypes),
    Dynamic(&'a OwnedRecipeIngredient),
}

impl GenericIngredient<'_> {
    #[must_use]
    pub fn match_item(&self, item: &Item) -> bool {
        match self {
            Self::Vanilla(v) => v.match_item(item),
            Self::Dynamic(d) => d.match_item(item),
        }
    }

    #[must_use]
    pub fn match_stack(&self, stack: &ItemStack) -> bool {
        match self {
            Self::Vanilla(v) => !stack.is_empty() && v.match_item(stack.item),
            Self::Dynamic(d) => d.match_stack(stack),
        }
    }
}

pub fn take_n_ingredient(
    inventory: &PlayerInventory,
    ingredient: &GenericIngredient<'_>,
    count: u8,
) -> ItemStack {
    let mut taken = 0u8;
    let mut result: Option<ItemStack> = None;

    let mut main_inventory = inventory
        .main_inventory
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for stack in main_inventory.iter_mut() {
        if !stack.is_empty() && ingredient.match_stack(stack) {
            if let Some(existing) = &result
                && !existing.are_items_and_components_equal(stack)
            {
                continue;
            }
            let max_stack = result
                .as_ref()
                .map_or_else(|| stack.get_max_stack_size(), ItemStack::get_max_stack_size);
            let target_count = count.min(max_stack);
            if taken >= target_count {
                break;
            }
            let to_take = (target_count - taken).min(stack.item_count);
            let sub_stack = stack.split(to_take);
            taken += sub_stack.item_count;

            match &mut result {
                None => result = Some(sub_stack),
                Some(r) => r.item_count += sub_stack.item_count,
            }

            if taken >= target_count {
                break;
            }
        }
    }
    result.unwrap_or_else(|| ItemStack::EMPTY.clone())
}

/// Takes up to `count` items matching `prototype` (exact item + components) from `inventory`.
pub fn take_n_matching_stack(
    inventory: &PlayerInventory,
    prototype: &ItemStack,
    count: u8,
) -> ItemStack {
    if count == 0 || prototype.is_empty() {
        return ItemStack::EMPTY.clone();
    }
    let mut main_inventory = inventory
        .main_inventory
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut result: Option<ItemStack> = None;
    let mut taken: u8 = 0;
    let target_count = count.min(prototype.get_max_stack_size());
    for slot in main_inventory.iter_mut() {
        if slot.is_empty() || !slot.are_items_and_components_equal(prototype) {
            continue;
        }
        let need = target_count - taken;
        let can_take = slot.item_count.min(need);
        if let Some(ref mut res) = result {
            res.item_count += can_take;
        } else {
            let mut copy = slot.clone();
            copy.item_count = can_take;
            result = Some(copy);
        }
        slot.decrement(can_take);
        taken += can_take;
        if taken >= target_count {
            break;
        }
    }
    result.unwrap_or_else(|| ItemStack::EMPTY.clone())
}

fn collect_inventory_buckets(inventory: &PlayerInventory) -> Vec<(ItemStack, u8, u32)> {
    let mut available: Vec<(ItemStack, u8, u32)> = Vec::new();
    let main_inventory = inventory
        .main_inventory
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    for stack in main_inventory.iter() {
        if !stack.is_empty() {
            let max_stack = stack.get_max_stack_size();
            if let Some(e) = available
                .iter_mut()
                .find(|(s, ms, _)| s.are_items_and_components_equal(stack) && *ms == max_stack)
            {
                e.2 += u32::from(stack.item_count);
            } else {
                available.push((stack.clone(), max_stack, u32::from(stack.item_count)));
            }
        }
    }
    available
}

fn assign_ingredients_recursive(
    order: &[usize],
    pos: usize,
    ingredients: &[GenericIngredient<'_>],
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

/// Finds a complete assignment of inventory item prototypes for `ingredients` at `amount` per slot,
/// avoiding greedy failures when a broad ingredient precedes an exact/component-matched one.
#[must_use]
pub fn plan_recipe_assignment(
    ingredients: &[GenericIngredient<'_>],
    inventory: &PlayerInventory,
    amount: u8,
) -> Option<Vec<ItemStack>> {
    if amount == 0 {
        return Some(Vec::new());
    }
    let mut budget = collect_inventory_buckets(inventory);
    let amount_u32 = u32::from(amount);
    let mut order: Vec<usize> = (0..ingredients.len()).collect();
    order.sort_by_key(|&i| {
        budget
            .iter()
            .filter(|(stack, max_stack, count)| {
                *count >= amount_u32
                    && u32::from(*max_stack) >= amount_u32
                    && ingredients[i].match_stack(stack)
            })
            .count()
    });
    let mut chosen = vec![0usize; ingredients.len()];
    if !assign_ingredients_recursive(&order, 0, ingredients, amount_u32, &mut budget, &mut chosen) {
        return None;
    }
    Some(
        chosen
            .into_iter()
            .map(|idx| budget[idx].0.clone())
            .collect(),
    )
}

#[must_use]
pub fn compute_biggest_craftable(
    ingredients: &[GenericIngredient<'_>],
    inventory: &PlayerInventory,
) -> u8 {
    let available = collect_inventory_buckets(inventory);
    let mut order: Vec<usize> = (0..ingredients.len()).collect();
    order.sort_by_key(|&i| {
        available
            .iter()
            .filter(|(stack, _, _)| ingredients[i].match_stack(stack))
            .count()
    });
    let mut chosen = vec![0usize; ingredients.len()];
    for amount in (1u32..=64).rev() {
        let mut budget = available.clone();
        if assign_ingredients_recursive(&order, 0, ingredients, amount, &mut budget, &mut chosen) {
            return amount as u8;
        }
    }
    0
}
