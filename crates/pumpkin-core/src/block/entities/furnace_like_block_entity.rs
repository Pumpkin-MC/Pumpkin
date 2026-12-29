use pumpkin_data::{BlockId, item::Item, item_stack::ItemStack};

use crate::block::entities::{BlockEntity, PropertyDelegate};
pub use pumpkin_inventory::ExperienceContainer;
use pumpkin_inventory::crafting::recipe_provider::{GenericCookingRecipe, RecipeProvider};
use pumpkin_inventory::{Clearable, Inventory};

/// `AbstractFurnaceBlockEntity.BURN_TIME_STANDARD`, the cooking time of an item without a recipe.
const BURN_TIME_STANDARD: u16 = 200;

/// `AbstractFurnaceBlockEntity.getTotalCookTime`. Bounded because the time is saved as a short.
pub(crate) fn total_cook_time(recipe: Option<&GenericCookingRecipe>) -> u16 {
    recipe.map_or(BURN_TIME_STANDARD, |recipe| {
        recipe.cooking_time().clamp(0, i32::from(i16::MAX)) as u16
    })
}

/// `AbstractFurnaceBlockEntity.canBurn` for `count` of `item`, which has no component changes.
/// Also checks that `input` was not taken out or swapped since the tick read it.
pub(crate) fn can_burn(
    items: &[ItemStack; 3],
    input: &Item,
    (item, count): (&Item, u8),
    max_count: u8,
) -> bool {
    if items[0].is_empty() || items[0].item != input {
        return false;
    }
    let stored = &items[2];
    stored.is_empty()
        || stored.item == item
            && stored.patch.is_empty()
            && stored.item_count.saturating_add(count) <= max_count.min(stored.get_max_stack_size())
}

/// `FurnaceLikeProperties::handles_block_id` also matches `REDSTONE_WALL_TORCH`, which shares the
/// same `lit`+`facing` property layout as the cooking blocks - so it can't be used to guard
/// against a furnace/blast furnace/smoker entity outliving its block.
pub(crate) const fn is_cooking_block(id: BlockId) -> bool {
    matches!(
        id,
        BlockId::FURNACE | BlockId::BLAST_FURNACE | BlockId::SMOKER
    )
}

/// Trait for extracting smelting experience from cooking block entities.
pub trait CookingBlockEntityBase:
    Sync + Send + Inventory + PropertyDelegate + BlockEntity + Clearable
{
    fn get_cooking_time_spent(&self) -> u16;
    fn get_cooking_total_time(&self) -> u16;
    fn get_lit_time_remaining(&self) -> u16;
    fn get_lit_total_time(&self) -> u16;

    /// Track that a recipe was used (for XP calculation on extraction)
    /// Uses the result item ID as the recipe identifier
    fn add_recipe_used(&self, recipe: &GenericCookingRecipe);
    /// Extract and reset accumulated experience, returning the total as an integer
    /// Calculates XP from tracked recipes and clears the `recipes_used` map
    fn extract_experience_from_recipes(&self, recipes: &dyn RecipeProvider) -> i32;

    fn get_input_item(&self) -> ItemStack;
    fn get_fuel_item(&self) -> ItemStack;
    fn get_output_item(&self) -> ItemStack;

    fn set_cooking_time_spent(&self, spent_time: u16);
    fn set_cooking_total_time(&self, total_time: u16);
    /// Sets the total time unless `input` was swapped out since the tick read it.
    fn set_cooking_total_time_for(&self, input: &Item, total_time: u16);
    fn set_lit_time_remaining(&self, remaining_time: u16);
    fn set_lit_total_time(&self, total_time: u16);

    fn is_burning(&self) -> bool;
    /// Cooks one `input`, unless it was swapped out or the output has no room.
    fn craft_recipe(&self, input: &Item, recipe: &GenericCookingRecipe) -> bool;
}

#[macro_export]
macro_rules! impl_cooking_block_entity_base {
    ($struct_name:ty) => {
        impl CookingBlockEntityBase for $struct_name {
            fn get_cooking_time_spent(&self) -> u16 {
                self.cooking_time_spent.load(Ordering::Relaxed)
            }

            fn get_cooking_total_time(&self) -> u16 {
                self.cooking_total_time.load(Ordering::Relaxed)
            }

            fn get_lit_time_remaining(&self) -> u16 {
                self.lit_time_remaining.load(Ordering::Relaxed)
            }

            fn get_lit_total_time(&self) -> u16 {
                self.lit_total_time.load(Ordering::Relaxed)
            }

            fn get_input_item(&self) -> ItemStack {
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items[0].clone()
            }

            fn get_fuel_item(&self) -> ItemStack {
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items[1].clone()
            }

            fn get_output_item(&self) -> ItemStack {
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items[2].clone()
            }

            fn set_cooking_time_spent(&self, spent_time: u16) {
                self.cooking_time_spent.store(spent_time, Ordering::Relaxed);
            }

            fn set_cooking_total_time(&self, total_time: u16) {
                self.cooking_total_time.store(total_time, Ordering::Relaxed);
            }

            fn set_cooking_total_time_for(
                &self,
                input: &pumpkin_data::item::Item,
                total_time: u16,
            ) {
                // `on_stack_set` clears the time under the write lock.
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if items[0].item == input {
                    self.set_cooking_total_time(total_time);
                }
            }

            fn set_lit_time_remaining(&self, remaining_time: u16) {
                self.lit_time_remaining
                    .store(remaining_time, Ordering::Relaxed);
            }

            fn set_lit_total_time(&self, total_time: u16) {
                self.lit_total_time.store(total_time, Ordering::Relaxed);
            }

            fn is_burning(&self) -> bool {
                self.get_lit_time_remaining() > 0
            }

            fn add_recipe_used(
                &self,
                recipe: &pumpkin_inventory::crafting::recipe_provider::GenericCookingRecipe,
            ) {
                // Track recipe usage by recipe ID for XP calculation
                let recipe_id = recipe.recipe_id();
                let mut recipes = self
                    .recipes_used
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(count) = recipes.get_mut(recipe_id) {
                    *count += 1;
                } else {
                    recipes.insert(recipe_id.to_string(), 1);
                }
            }

            fn extract_experience_from_recipes(
                &self,
                recipes: &dyn pumpkin_inventory::crafting::recipe_provider::RecipeProvider,
            ) -> i32 {
                // Calculate total XP from tracked recipes and clear the map (vanilla behavior)
                let mut recipes_used = self
                    .recipes_used
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut total_xp: f32 = 0.0;
                for (recipe_id, count) in recipes_used.iter() {
                    // Look up the recipe's XP value
                    if let Some(xp) = recipes.get_cooking_experience(recipe_id) {
                        total_xp += xp * (*count as f32);
                    }
                }
                recipes_used.clear();
                total_xp.floor() as i32
            }

            fn craft_recipe(
                &self,
                input: &pumpkin_data::item::Item,
                recipe: &pumpkin_inventory::crafting::recipe_provider::GenericCookingRecipe,
            ) -> bool {
                let Some((item, count)) = recipe.result() else {
                    return false;
                };
                let max_count = self.get_max_count_per_stack();
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !$crate::block::entities::furnace_like_block_entity::can_burn(
                    &items,
                    input,
                    (item, count),
                    max_count,
                ) {
                    return false;
                }

                if items[2].is_empty() {
                    items[2] = ItemStack::new(count, item);
                } else {
                    items[2].increment(count);
                }

                // Track recipe usage for XP calculation (vanilla RecipesUsed format)
                self.add_recipe_used(recipe);

                if items[0].item.id == pumpkin_data::item::Item::WET_SPONGE.id
                    && !items[1].is_empty()
                    && items[1].item.id == pumpkin_data::item::Item::BUCKET.id
                {
                    items[1] = ItemStack::new(1, &pumpkin_data::item::Item::WATER_BUCKET);
                }

                items[0].decrement(1);
                true
            }
        }
    };
}

#[macro_export]
macro_rules! impl_property_delegate_for_cooking {
    ($struct_name:ty) => {
        impl $crate::block::entities::PropertyDelegate for $struct_name {
            fn get_property(&self, index: i32) -> i32 {
                match index {
                    0 => self.get_lit_time_remaining() as i32,
                    1 => self.get_lit_total_time() as i32,
                    2 => self.get_cooking_time_spent() as i32,
                    3 => self.get_cooking_total_time() as i32,
                    _ => 0,
                }
            }

            fn set_property(&self, index: i32, value: i32) {
                let value = value as u16;
                match index {
                    0 => self.set_lit_time_remaining(value),
                    1 => self.set_lit_total_time(value),
                    2 => self.set_cooking_time_spent(value),
                    3 => self.set_cooking_total_time(value),
                    _ => {}
                }
            }

            fn get_properties_size(&self) -> i32 {
                4
            }
        }
    };
}

#[macro_export]
macro_rules! impl_clearable_for_cooking {
    ($struct_name:ty) => {
        impl pumpkin_inventory::Clearable for $struct_name {
            fn clear(&self) {
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items.fill_with(|| ItemStack::EMPTY.clone());
                self.mark_dirty();
            }
        }
    };
}

#[macro_export]
macro_rules! impl_experience_container_for_cooking {
    ($struct_name:ty) => {
        impl $crate::block::entities::furnace_like_block_entity::ExperienceContainer
            for $struct_name
        {
            fn extract_experience(
                &self,
                recipes: &dyn pumpkin_inventory::crafting::recipe_provider::RecipeProvider,
            ) -> i32 {
                // Delegate to the CookingBlockEntityBase method
                self.extract_experience_from_recipes(recipes)
            }
        }
    };
}

#[macro_export]
macro_rules! impl_inventory_for_cooking {
    ($struct_name:ty) => {
        impl pumpkin_inventory::Inventory for $struct_name {
            fn size(&self) -> usize {
                Self::INVENTORY_SIZE
            }

            fn is_empty(&self) -> bool {
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items.iter().all(|s| s.is_empty())
            }

            fn get_stack(&self, slot: usize) -> ItemStack {
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                items[slot].clone()
            }

            fn remove_stack(&self, slot: usize) -> ItemStack {
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let removed = std::mem::replace(&mut items[slot], ItemStack::EMPTY.clone());
                self.mark_dirty();
                removed
            }

            fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let res = if !items[slot].is_empty() && amount > 0 {
                    items[slot].split(amount)
                } else {
                    ItemStack::EMPTY.clone()
                };
                self.mark_dirty();
                res
            }

            fn set_stack(&self, slot: usize, stack: ItemStack) {
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let is_same_item = !stack.is_empty()
                    && ItemStack::are_items_and_components_equal(&items[slot], &stack);

                items[slot] = stack;
                self.on_stack_set(slot, is_same_item);

                // Always consider the inventory changed when setting a stack
                self.mark_dirty();
            }

            fn update_stack(
                &self,
                slot: usize,
                update: &mut dyn FnMut(&mut ItemStack) -> bool,
            ) -> bool {
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(stack) = items.get_mut(slot) else {
                    return false;
                };
                let old = (slot == 0).then(|| stack.clone());
                if !update(stack) {
                    return false;
                }
                let is_same_item = old.is_some_and(|old| {
                    !stack.is_empty() && ItemStack::are_items_and_components_equal(&old, stack)
                });
                self.on_stack_set(slot, is_same_item);
                true
            }

            fn mark_dirty(&self) {
                self.dirty.store(true, Ordering::Relaxed);
                self.comparator_dirty.store(true, Ordering::Relaxed);
            }

            fn is_valid_slot_for(&self, slot: usize, stack: &ItemStack) -> bool {
                match slot {
                    2 => false,
                    1 => stack
                        .get_data_component::<pumpkin_data::data_component_impl::CookingFuelImpl>()
                        .is_some()
                        || (stack.item.id == pumpkin_data::item::Item::BUCKET.id
                            && self.get_stack(1).item.id != pumpkin_data::item::Item::BUCKET.id),
                    _ => slot < Self::INVENTORY_SIZE,
                }
            }

            fn is_sided(&self) -> bool {
                true
            }

            fn get_slots_for_face(
                &self,
                direction: pumpkin_data::BlockDirection,
            ) -> &'static [usize] {
                match direction {
                    pumpkin_data::BlockDirection::Down => &[2, 1],
                    pumpkin_data::BlockDirection::Up => &[0],
                    _ => &[1],
                }
            }

            fn can_take_item_through_face(
                &self,
                slot: usize,
                stack: &ItemStack,
                direction: pumpkin_data::BlockDirection,
            ) -> bool {
                use pumpkin_data::tag::Taggable;
                if direction == pumpkin_data::BlockDirection::Down && slot == 1 {
                    stack
                        .item
                        .has_tag(&pumpkin_data::tag::Item::MINECRAFT_FURNACE_FUEL_BOTTOM_TAKEABLE)
                } else {
                    true
                }
            }

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
        }

        impl $struct_name {
            /// Vanilla `AbstractFurnaceBlockEntity.setItem`: a different input item restarts cooking.
            /// The next tick looks up the total time, which takes the world's recipes.
            fn on_stack_set(&self, slot: usize, is_same_item: bool) {
                if slot == 0 && !is_same_item {
                    self.set_cooking_total_time(0);
                    self.set_cooking_time_spent(0);
                }
            }
        }
    };
}

#[macro_export]
macro_rules! impl_block_entity_for_cooking {
    ($struct_name:ty,$recipe_kind:expr) => {
        impl $struct_name {
            fn cooking_timers(&self) -> [(&'static str, i16); 4] {
                [
                    ("cooking_total_time", self.get_cooking_total_time() as i16),
                    ("cooking_time_spent", self.get_cooking_time_spent() as i16),
                    ("lit_total_time", self.get_lit_total_time() as i16),
                    ("lit_time_remaining", self.get_lit_time_remaining() as i16),
                ]
            }

            pub(crate) fn cooking_timers_changed(
                &self,
                saved: &pumpkin_nbt::compound::NbtCompound,
            ) -> bool {
                self.cooking_timers()
                    .into_iter()
                    .any(|(name, value)| saved.get_short(name).unwrap_or(0) != value)
            }
        }

        impl $crate::block::entities::BlockEntity for $struct_name {
            fn has_unsaved_changes(&self, saved: &pumpkin_nbt::compound::NbtCompound) -> bool {
                self.is_dirty() || self.cooking_timers_changed(saved)
            }

            fn is_ticking(&self) -> bool {
                true
            }

            #[expect(clippy::too_many_lines)]
            fn tick(
                &self,
                world: &Arc<$crate::world::World>,
            ) {
                let is_burning = self.is_burning();
                let mut is_dirty = false;
                if self.is_burning() {
                    self.lit_time_remaining.fetch_sub(1, Ordering::Relaxed);
                }

                // Hoppers and plugins can swap the input during the tick, so the total time is
                // read together with the input it belongs to.
                let (top_item, bottom_item, mut total_time) =
                    if let Ok(items_guard) = self.items.try_read() {
                        (
                            items_guard[0].clone(),
                            items_guard[1].clone(),
                            self.get_cooking_total_time(),
                        )
                    } else {
                        return;
                    };

                let is_top_items_empty = top_item.is_empty();

                let bottom_items_is_empty = bottom_item.is_empty();
                let needs_total_time = total_time == 0;
                let furnace_recipe = if !is_top_items_empty
                    && (needs_total_time || self.is_burning() || !bottom_items_is_empty)
                {
                    world.get_cooking_recipe(top_item.item, $recipe_kind)
                } else {
                    None
                };
                if needs_total_time && !is_top_items_empty {
                    total_time = $crate::block::entities::furnace_like_block_entity::total_cook_time(
                        furnace_recipe.as_ref(),
                    );
                    self.set_cooking_total_time_for(top_item.item, total_time);
                }

                let can_accept_output = furnace_recipe
                    .as_ref()
                    .and_then(|recipe| recipe.result())
                    .is_some_and(|output| {
                        self.items.try_read().is_ok_and(|items| {
                            $crate::block::entities::furnace_like_block_entity::can_burn(
                                &items,
                                top_item.item,
                                output,
                                self.get_max_count_per_stack(),
                            )
                        })
                    });

                if self.is_burning() || !bottom_items_is_empty && !is_top_items_empty {
                    if !self.is_burning() && can_accept_output {
                        let is_fast = matches!(
                            $recipe_kind,
                            CookingRecipeKind::Blasting | CookingRecipeKind::Smoking
                        );
                        let fuel_component = bottom_item
                            .get_data_component::<pumpkin_data::data_component_impl::CookingFuelImpl>();
                        let adjusted_fuel_ticks = fuel_component
                            .map_or(0, |fuel| fuel.get_burn_ticks(is_fast));

                        let mut burn_ticks = adjusted_fuel_ticks;
                        let mut burn_cancelled = false;
                        if let Some(server) = world.server.upgrade() {
                            let mut burn_event = $crate::plugin::api::events::inventory::furnace_burn::FurnaceBurnEvent::new(
                                self.position,
                                bottom_item.item.registry_key.to_string(),
                                adjusted_fuel_ticks as u32,
                            );
                            burn_event = server.plugin_manager.fire_blocking(&server, burn_event);
                            if burn_event.cancelled {
                                burn_cancelled = true;
                            } else {
                                burn_ticks = burn_event.burn_time as u16;
                            }
                        }
                        if !burn_cancelled {
                            self.set_lit_time_remaining(burn_ticks);
                            self.set_lit_total_time(burn_ticks);

                            if self.is_burning() {
                                is_dirty = true;
                                if let Ok(mut items_guard) = self.items.try_write() {
                                    if !items_guard[1].is_empty() {
                                        let remainder = items_guard[1].item.crafting_remainder;
                                        items_guard[1].decrement(1);
                                        if let Some(remainder_item) = remainder
                                        {
                                            let remainder_stack = ItemStack::new(1, remainder_item);
                                            if items_guard[1].is_empty() {
                                                items_guard[1] = remainder_stack;
                                            } else {
                                                let pos = self.position.to_centered_f64();
                                                let entity = $crate::entity::Entity::new(
                                                    world.clone(),
                                                    pos,
                                                    &pumpkin_data::entity::EntityType::ITEM,
                                                );
                                                world.spawn_entity(std::sync::Arc::new(
                                                    $crate::entity::item::ItemEntity::new(
                                                        entity,
                                                        remainder_stack,
                                                    ),
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if self.is_burning() && can_accept_output {
                        let mut start_cancelled = false;
                        if self.get_cooking_time_spent() == 0 {
                            if let Some(server) = world.server.upgrade() {
                                let mut start_event = $crate::plugin::api::events::inventory::furnace_start_smelt::FurnaceStartSmeltEvent::new(
                                    self.position,
                                    top_item.item.registry_key.to_string(),
                                    u32::from(total_time),
                                );
                                start_event = server.plugin_manager.fire_blocking(&server, start_event);
                                if start_event.cancelled {
                                    start_cancelled = true;
                                } else {
                                    total_time = start_event.cooking_time as u16;
                                    self.set_cooking_total_time_for(top_item.item, total_time);
                                }
                            }
                        }
                        if !start_cancelled {
                            let time_spent =
                                self.cooking_time_spent.fetch_add(1, Ordering::Relaxed) + 1;

                            if time_spent >= total_time {
                                self.set_cooking_time_spent(0);
                                if let Some(cooking_recipe) = &furnace_recipe {
                                    self.set_cooking_total_time_for(
                                        top_item.item,
                                        $crate::block::entities::furnace_like_block_entity::total_cook_time(
                                            Some(cooking_recipe),
                                        ),
                                    );

                                    let mut smelt_cancelled = false;
                                    if let Some(server) = world.server.upgrade() {
                                        let mut smelt_event = $crate::plugin::api::events::inventory::furnace_smelt::FurnaceSmeltEvent::new(
                                            self.position,
                                            top_item.item.registry_key.to_string(),
                                            cooking_recipe.result_id().to_string(),
                                        );
                                        smelt_event = server.plugin_manager.fire_blocking(&server, smelt_event);
                                        if smelt_event.cancelled {
                                            smelt_cancelled = true;
                                        }
                                    }
                                    if !smelt_cancelled {
                                        self.craft_recipe(top_item.item, cooking_recipe);
                                        is_dirty = true;
                                    }
                                }
                            }
                        }
                    } else {
                        self.set_cooking_time_spent(0);
                    }
                } else if !self.is_burning() && self.get_cooking_time_spent() > 0 {
                    let _ = self.cooking_time_spent.try_update(
                        Ordering::Acquire,
                        Ordering::Acquire,
                        |v| {
                            Some(
                                v.saturating_sub(2)
                                    .min(self.cooking_total_time.load(Ordering::Acquire)),
                            )
                        },
                    );
                }

                if is_burning != self.is_burning() {
                    is_dirty = true;
                    let (furnace_block, furnace_block_state) =
                        world.get_block_and_state(&self.position);
                    if $crate::block::entities::furnace_like_block_entity::is_cooking_block(
                        furnace_block.id,
                    ) {
                        let mut props =
                            pumpkin_data::block_properties::FurnaceLikeProperties::from_state_id(
                                furnace_block_state.id,
                            );

                        props.lit = self.is_burning();
                        world.set_block_state(
                            &self.position,
                            props.to_state_id(furnace_block),
                            $crate::world::BlockFlags::NOTIFY_ALL,
                        );
                    }
                }

                if is_dirty {
                    self.mark_dirty();
                }
            }

            fn resource_location(&self) -> &'static str {
                Self::ID
            }

            fn get_position(&self) -> BlockPos {
                self.position
            }

            fn from_nbt(nbt: &pumpkin_nbt::compound::NbtCompound, position: BlockPos) -> Self
            where
                Self: Sized,
            {
                let cooking_total_time = AtomicU16::new(
                    nbt.get_short("cooking_total_time")
                        .map_or(0, |cooking_total_time| cooking_total_time as u16),
                );
                let cooking_time_spent = AtomicU16::new(
                    nbt.get_short("cooking_time_spent")
                        .map_or(0, |cooking_time_spent| cooking_time_spent as u16),
                );
                let lit_total_time = AtomicU16::new(
                    nbt.get_short("lit_total_time")
                        .map_or(0, |lit_total_time| lit_total_time as u16),
                );
                let lit_time_remaining = AtomicU16::new(
                    nbt.get_short("lit_time_remaining")
                        .map_or(0, |lit_time_remaining| lit_time_remaining as u16),
                );
                // Load RecipesUsed from NBT (vanilla format: map of recipe ID -> craft count)
                let mut recipes_used_map = HashMap::new();
                if let Some(recipes_compound) = nbt.get_compound("RecipesUsed") {
                    for (recipe_id, tag) in &recipes_compound.child_tags {
                        if let pumpkin_nbt::tag::NbtTag::Int(count) = tag {
                            recipes_used_map.insert(recipe_id.to_string(), *count as u32);
                        }
                    }
                }

                let mut furnace = Self {
                    position,
                    dirty: AtomicBool::new(false),
                    comparator_dirty: AtomicBool::new(false),
                    items: std::sync::RwLock::new(from_fn(|_| ItemStack::EMPTY.clone())),
                    cooking_total_time,
                    cooking_time_spent,
                    lit_total_time,
                    lit_time_remaining,
                    recipes_used: std::sync::Mutex::new(recipes_used_map),
                    metadata: $crate::block::entities::ContainerMetadata::from_nbt(nbt),
                };
                pumpkin_inventory::sync_read_items_from_nbt(nbt, furnace.items.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));

                furnace
            }

            fn write_nbt(&self, nbt: &mut pumpkin_nbt::compound::NbtCompound) {
                for (name, value) in self.cooking_timers() {
                    nbt.put_short(name, value);
                }

                // Save RecipesUsed in vanilla format (map of recipe ID -> craft count)
                {
                    let recipes = self
                        .recipes_used
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if !recipes.is_empty() {
                        let mut recipes_compound = pumpkin_nbt::compound::NbtCompound::new();
                        for (recipe_id, count) in recipes.iter() {
                            recipes_compound.put(
                                recipe_id.as_str(),
                                pumpkin_nbt::tag::NbtTag::Int(*count as i32),
                            );
                        }
                        nbt.put(
                            "RecipesUsed",
                            pumpkin_nbt::tag::NbtTag::Compound(recipes_compound),
                        );
                    }
                }

                self.write_inventory_nbt(nbt, true);
                self.metadata.write_nbt(nbt);
            }

            fn apply_item_components(&self, stack: &ItemStack) {
                self.metadata.apply_item_components(stack);
                let mut items = self
                    .items
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                $crate::block::entities::apply_container_items_to_slice(stack, &mut *items);
            }

            fn collect_item_components(&self, stack: &mut ItemStack) {
                self.metadata.collect_name_only(stack);
            }

            fn collect_pick_item_components(&self, stack: &mut ItemStack) {
                self.metadata.collect_item_components(stack);
                let items = self
                    .items
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                $crate::block::entities::collect_container_items_from_slice(&*items, stack);
            }

            fn get_lock(&self) -> Option<pumpkin_data::data_component_impl::LockImpl> {
                self.metadata.get_lock()
            }

            fn get_custom_name(&self) -> Option<pumpkin_util::text::TextComponent> {
                self.metadata.get_custom_name()
            }

            fn get_inventory(
                self: Arc<Self>,
            ) -> Option<Arc<dyn pumpkin_inventory::Inventory>> {
                Some(self)
            }

            fn is_comparator_dirty(&self) -> bool {
                self.comparator_dirty.load(Ordering::Relaxed)
            }

            fn clear_comparator_dirty(&self) {
                self.comparator_dirty.store(false, Ordering::Relaxed);
            }


            fn is_dirty(&self) -> bool {
                self.dirty.load(Ordering::Relaxed)
            }

            fn clear_dirty(&self) {
                self.dirty.store(false, Ordering::Relaxed);
            }

            fn chunk_data_nbt(&self) -> Option<pumpkin_nbt::compound::NbtCompound> {
                let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
                for (name, value) in self.cooking_timers() {
                    nbt.put_short(name, value);
                }

                if let Ok(recipes) = self.recipes_used.lock() {
                    if !recipes.is_empty() {
                        let mut recipes_compound = pumpkin_nbt::compound::NbtCompound::new();
                        for (recipe_id, count) in recipes.iter() {
                            recipes_compound.put(
                                recipe_id.as_str(),
                                pumpkin_nbt::tag::NbtTag::Int(*count as i32),
                            );
                        }
                        nbt.put(
                            "RecipesUsed",
                            pumpkin_nbt::tag::NbtTag::Compound(recipes_compound),
                        );
                    }
                }

                if let Ok(guard) = self.items.try_read() {
                    pumpkin_inventory::sync_write_items_to_nbt(&*guard, &mut nbt);
                }
                Some(nbt)
            }

            fn bedrock_block_actor_data(&self, _state_id: pumpkin_data::BlockStateId) -> Option<pumpkin_nbt::compound::NbtCompound> {
                let bedrock_id = match $recipe_kind {
                    pumpkin_data::recipes::CookingRecipeKind::Smelting => "Furnace",
                    pumpkin_data::recipes::CookingRecipeKind::Blasting => "BlastFurnace",
                    pumpkin_data::recipes::CookingRecipeKind::Smoking => "Smoker",
                    _ => "Furnace",
                };
                Some($crate::block::entities::furnace_like_block_entity::build_furnace_actor(
                    bedrock_id,
                    self.position,
                    self.get_cooking_time_spent(),
                    self.get_lit_time_remaining(),
                    self.get_lit_total_time(),
                    0,
                    None,
                ))
            }

            fn as_any(&self) -> &dyn std::any::Any {
                self
            }

            fn to_property_delegate(
                self: Arc<Self>,
            ) -> Option<Arc<dyn $crate::block::entities::PropertyDelegate>> {
                Some(self as Arc<dyn $crate::block::entities::PropertyDelegate>)
            }

            fn to_experience_container(
                self: Arc<Self>,
            ) -> Option<
                Arc<dyn $crate::block::entities::furnace_like_block_entity::ExperienceContainer>,
            > {
                Some(
                    self as Arc<
                        dyn $crate::block::entities::furnace_like_block_entity::ExperienceContainer,
                    >,
                )
            }
        }
    };
}

/// Builds the Bedrock block-actor NBT for cooking appliances (Furnace, Smoker, `BlastFurnace`).
#[must_use]
pub fn build_furnace_actor(
    id: &'static str,
    position: pumpkin_util::math::position::BlockPos,
    cook_time: u16,
    lit_remaining: u16,
    lit_total: u16,
    stored_xp: i32,
    custom_name: Option<&str>,
) -> pumpkin_nbt::compound::NbtCompound {
    super::bedrock::BedrockBlockActorBuilder::new(id, position)
        .custom_name(custom_name)
        .put_short("BurnTime", lit_remaining as i16)
        .put_short("BurnDuration", lit_total as i16)
        .put_short("CookTime", cook_time as i16)
        .put_short("StoredXPInt", stored_xp.clamp(0, i16::MAX as i32) as i16)
        .finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block::entities::furnace::FurnaceBlockEntity, test_support::TestServer};
    use pumpkin_data::{dimension::Dimension, recipes::RecipeCategoryTypes};
    use pumpkin_protocol::codec::recipe::{
        DynamicRecipe, OwnedCookingRecipe, OwnedCookingRecipeType, OwnedRecipeIngredient,
        OwnedRecipeResult,
    };
    use pumpkin_util::math::position::BlockPos;

    fn add_smelting_recipe(server: &TestServer, result: &str, count: u8) {
        server
            .recipe_manager
            .add_recipe(DynamicRecipe::Cooking(OwnedCookingRecipeType::Smelting(
                std::sync::Arc::new(OwnedCookingRecipe {
                    recipe_id: "test:sticks".into(),
                    category: RecipeCategoryTypes::Misc,
                    group: None,
                    ingredient: OwnedRecipeIngredient::Simple("minecraft:stick".into()),
                    cooking_time: 3,
                    experience: 1.5,
                    result: OwnedRecipeResult {
                        item_id: format!("minecraft:{result}"),
                        count,
                    },
                }),
            )));
    }

    #[test]
    fn data_pack_recipe_cooks_with_its_own_time_count_and_experience() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        add_smelting_recipe(&server, "diamond", 2);
        let furnace = FurnaceBlockEntity::new(BlockPos::new(0, 64, 0));
        furnace.set_stack(0, ItemStack::new(2, &Item::STICK));
        furnace.set_lit_time_remaining(100);

        for _ in 0..5 {
            furnace.tick(&world);
        }
        assert_eq!(furnace.get_input_item().item_count, 1);
        furnace.tick(&world);

        assert!(furnace.get_input_item().is_empty());
        let output = furnace.get_output_item();
        assert_eq!((output.item, output.item_count), (&Item::DIAMOND, 4));
        let recipes = server.recipe_manager.as_ref();
        assert_eq!(furnace.extract_experience_from_recipes(recipes), 3);
    }

    #[test]
    fn result_larger_than_a_stack_does_not_cook() {
        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        add_smelting_recipe(&server, "diamond_sword", 2);
        let furnace = FurnaceBlockEntity::new(BlockPos::new(0, 64, 0));
        furnace.set_stack(0, ItemStack::new(1, &Item::STICK));
        furnace.set_stack(1, ItemStack::new(1, &Item::COAL));

        for _ in 0..5 {
            furnace.tick(&world);
        }

        assert_eq!(furnace.get_input_item().item_count, 1);
        assert_eq!(furnace.get_fuel_item().item_count, 1);
        assert!(furnace.get_output_item().is_empty());
    }

    #[test]
    fn furnace_actor_builder() {
        let pos = BlockPos::new(10, 60, 20);
        let nbt = build_furnace_actor("Smoker", pos, 150, 40, 200, 5, Some("Custom Smoker"));
        assert_eq!(nbt.get_string("id"), Some("Smoker"));
        assert_eq!(nbt.get_string("CustomName"), Some("Custom Smoker"));
        assert_eq!(nbt.get_short("CookTime"), Some(150));
        assert_eq!(nbt.get_short("BurnTime"), Some(40));
        assert_eq!(nbt.get_short("BurnDuration"), Some(200));
        assert_eq!(nbt.get_short("StoredXPInt"), Some(5));
        assert_eq!(nbt.get_bool("isMovable"), Some(true));
    }
}
