use std::any::Any;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::crafting::recipe_provider::RecipeProvider;
use crate::inventory::Inventory;
use crate::inventory::SimpleInventory;
use crate::player::player_inventory::PlayerInventory;
use crate::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenProperty,
};
use crate::slot::{NormalSlot, Slot};
use crate::window_property::PropertyDelegate;

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::DataComponentImpl;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::recipes::RECIPES_STONECUTTING;
use pumpkin_data::screen::WindowType;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_protocol::codec::recipe::DynamicRecipe;
use pumpkin_protocol::java::server::play::SlotActionType;

pub struct StonecutterRecipeChoice {
    pub recipe_id: String,
    pub result_id: String,
    pub count: u8,
    pub components: &'static [(DataComponent, &'static dyn DataComponentImpl)],
    pub assembled_stack: Option<ItemStack>,
    pub permission: Option<String>,
}

impl StonecutterRecipeChoice {
    #[must_use]
    pub fn assemble(&self) -> ItemStack {
        if let Some(stack) = &self.assembled_stack {
            return stack.clone();
        }
        let key = self
            .result_id
            .strip_prefix("minecraft:")
            .unwrap_or(&self.result_id);
        let Some(item) = Item::from_registry_key(key) else {
            return ItemStack::EMPTY.clone();
        };
        let mut stack = ItemStack::new(self.count, item);
        for (component, value) in self.components {
            stack.patch.push((*component, Some(value.clone_dyn())));
        }
        stack
    }
}

#[must_use]
pub fn get_stonecutter_recipes(
    input: &ItemStack,
    provider: Option<&dyn RecipeProvider>,
) -> Vec<StonecutterRecipeChoice> {
    if input.is_empty() {
        return Vec::new();
    }
    let item = input.item;
    let mut results = Vec::new();
    let disabled = provider.map(RecipeProvider::get_disabled_vanilla_recipes);
    for r in RECIPES_STONECUTTING {
        if disabled
            .as_ref()
            .is_some_and(|mask| mask.is_disabled(r.recipe_id))
        {
            continue;
        }
        if r.ingredient.match_item(item) {
            results.push(StonecutterRecipeChoice {
                recipe_id: r.recipe_id.to_string(),
                result_id: r.result.id.to_string(),
                count: r.result.count,
                components: r.result.components,
                assembled_stack: None,
                permission: None,
            });
        }
    }
    if let Some(provider) = provider {
        // Java numbers the buttons using the advertised item holder set.
        for dynamic in provider.get_dynamic_recipes().iter() {
            if let DynamicRecipe::Stonecutting(r) = dynamic
                && provider.can_use_recipe(r.permission.as_deref())
                && r.ingredient.match_item(input.item)
            {
                let assembled_stack = Some(r.result.to_item_stack());
                results.push(StonecutterRecipeChoice {
                    recipe_id: r.recipe_id.clone(),
                    result_id: r.result.item_id.clone(),
                    count: r.result.count,
                    components: &[],
                    assembled_stack,
                    permission: r.permission.clone(),
                });
            }
        }
    }
    results
}

pub struct StonecutterState {
    pub input_inventory: Arc<SimpleInventory>,
    pub output_inventory: Arc<SimpleInventory>,
    pub selected_recipe_index: AtomicI32,
    /// Last observed input stack identity (item + components) for cache invalidation.
    /// Count-only changes preserve the cached choices and selection.
    pub last_input: Mutex<ItemStack>,
    /// The choices for `last_input`, which a reload leaves as they are (vanilla `recipesForInput`).
    pub recipes_for_input: Mutex<Arc<[StonecutterRecipeChoice]>>,
    pub last_sound_time: AtomicI64,
    pub recipe_provider: Option<Arc<dyn RecipeProvider>>,
}

impl StonecutterState {
    fn recipes_for_input(&self) -> Arc<[StonecutterRecipeChoice]> {
        self.recipes_for_input
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn is_valid_recipe_index(&self, index: i32) -> bool {
        index >= 0 && (index as usize) < self.recipes_for_input().len()
    }

    fn is_choice_permitted(&self, choice: &StonecutterRecipeChoice) -> bool {
        let input = self.input_inventory.get_stack(0);
        if input.is_empty()
            || !self
                .last_input
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .are_items_and_components_equal(&input)
        {
            return false;
        }
        let Some(provider) = self.recipe_provider.as_deref() else {
            return true;
        };
        let Some(output) = &choice.assembled_stack else {
            return !provider.is_vanilla_recipe_disabled(&choice.recipe_id);
        };
        provider.get_dynamic_recipes().iter().any(|recipe| {
            matches!(recipe, DynamicRecipe::Stonecutting(r)
                if r.recipe_id == choice.recipe_id
                    && r.permission == choice.permission
                    && provider.can_use_recipe(r.permission.as_deref())
                    && r.ingredient.match_stack(&input)
                    && r.result.to_item_stack().is_same_stack(output))
        })
    }

    pub fn is_selected_recipe_permitted(&self) -> bool {
        let index = self.selected_recipe_index.load(Ordering::Relaxed);
        if index < 0 {
            return false;
        }
        let recipes = self.recipes_for_input();
        let valid = recipes.get(index as usize).is_some_and(|choice| {
            self.is_choice_permitted(choice)
                && choice
                    .assemble()
                    .is_same_stack(&self.output_inventory.get_stack(0))
        });
        if !valid {
            self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
        }
        valid
    }

    pub fn slots_changed(&self) {
        let input = self.input_inventory.get_stack(0);
        let mut last = self
            .last_input
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.are_items_and_components_equal(&input) {
            return;
        }
        let item_changed = last.get_item().id != input.get_item().id;
        *last = if input.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            input.copy_with_count(1)
        };
        drop(last);
        if item_changed {
            self.selected_recipe_index.store(-1, Ordering::Relaxed);
            self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
            let recipes = get_stonecutter_recipes(&input, self.recipe_provider.as_deref());
            *self
                .recipes_for_input
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = recipes.into();
        } else {
            self.setup_result_slot(self.selected_recipe_index.load(Ordering::Relaxed));
        }
    }

    pub fn setup_result_slot(&self, index: i32) {
        let recipes = self.recipes_for_input();
        let result = if index >= 0
            && let Some(recipe) = recipes.get(index as usize)
            && self.is_choice_permitted(recipe)
        {
            recipe.assemble()
        } else {
            ItemStack::EMPTY.clone()
        };
        self.output_inventory.set_stack(0, result);
    }
}

impl PropertyDelegate for StonecutterState {
    fn get_property(&self, index: i32) -> i32 {
        if index == 0 {
            self.selected_recipe_index.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    fn set_property(&self, index: i32, value: i32) {
        if index == 0 {
            self.selected_recipe_index.store(value, Ordering::Relaxed);
        }
    }

    fn get_properties_size(&self) -> i32 {
        1
    }
}

pub struct StonecutterScreenHandler {
    behaviour: ScreenHandlerBehaviour,
    pub input_inventory: Arc<SimpleInventory>,
    pub output_inventory: Arc<SimpleInventory>,
    pub state: Arc<StonecutterState>,
}

impl StonecutterScreenHandler {
    pub const INPUT_SLOT: i32 = 0;
    pub const RESULT_SLOT: i32 = 1;
    pub const INV_SLOT_START: i32 = 2;
    pub const INV_SLOT_END: i32 = 29;
    pub const USE_ROW_SLOT_START: i32 = 29;
    pub const USE_ROW_SLOT_END: i32 = 38;

    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        recipe_provider: Option<Arc<dyn RecipeProvider>>,
    ) -> Self {
        let behaviour = ScreenHandlerBehaviour::new(sync_id, Some(WindowType::Stonecutter));
        let input_inventory = Arc::new(SimpleInventory::new(1));
        let output_inventory = Arc::new(SimpleInventory::new(1));
        let state = Arc::new(StonecutterState {
            input_inventory: input_inventory.clone(),
            output_inventory: output_inventory.clone(),
            selected_recipe_index: AtomicI32::new(-1),
            last_input: Mutex::new(ItemStack::EMPTY.clone()),
            recipes_for_input: Mutex::default(),
            last_sound_time: AtomicI64::new(0),
            recipe_provider,
        });

        let mut handler = Self {
            behaviour,
            input_inventory: input_inventory.clone(),
            output_inventory: output_inventory.clone(),
            state: state.clone(),
        };

        handler.add_slot(Arc::new(NormalSlot::new(
            input_inventory as Arc<dyn Inventory>,
            0,
        )));
        handler.add_slot(Arc::new(StonecutterOutputSlot::new(
            output_inventory as Arc<dyn Inventory>,
            state.clone(),
            0,
        )));

        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&player_inventory);
        handler.add_property(ScreenProperty::new(state, 0));

        handler
    }

    pub fn update_output(&self) {
        self.state.slots_changed();
        self.state
            .setup_result_slot(self.state.selected_recipe_index.load(Ordering::Relaxed));
    }

    /// Selects the choice at `index`, or none when there is no such choice.
    pub fn set_selected_recipe(&self, index: Option<usize>) {
        self.state.slots_changed();
        let index = index
            .and_then(|index| i32::try_from(index).ok())
            .filter(|&index| self.state.is_valid_recipe_index(index))
            .unwrap_or(-1);
        self.state
            .selected_recipe_index
            .store(index, Ordering::Relaxed);
        self.state.setup_result_slot(index);
    }

    /// The choices a recipe index refers to.
    #[must_use]
    pub fn recipes_for_input(&self) -> Arc<[StonecutterRecipeChoice]> {
        self.state.slots_changed();
        self.state.recipes_for_input()
    }

    #[must_use]
    pub fn get_available_recipes(&self, input: &ItemStack) -> Vec<StonecutterRecipeChoice> {
        get_stonecutter_recipes(input, self.state.recipe_provider.as_deref())
    }

    fn accepts_input(&self, stack: &ItemStack) -> bool {
        !self.get_available_recipes(stack).is_empty()
    }
}

impl ScreenHandler for StonecutterScreenHandler {
    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn on_button_click(&mut self, _player: &dyn InventoryPlayer, button_id: i32) -> bool {
        self.state.slots_changed();
        if self.state.selected_recipe_index.load(Ordering::Relaxed) == button_id {
            return false;
        }
        if self.state.is_valid_recipe_index(button_id) {
            self.state
                .selected_recipe_index
                .store(button_id, Ordering::Relaxed);
            self.state.setup_result_slot(button_id);
        }
        true
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        self.internal_on_slot_click(slot_index, button, action_type, player);
        self.state.slots_changed();
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let Some(slot) = self.get_behaviour().slots.get(slot_index as usize).cloned() else {
            return ItemStack::EMPTY.clone();
        };
        if !slot.has_stack() || !slot.can_take_items(player) {
            return ItemStack::EMPTY.clone();
        }

        let mut stack = slot.get_cloned_stack();
        let clicked = stack.clone();
        if slot_index == Self::RESULT_SLOT {
            player.on_crafted_post_process(&mut stack);
            if !self.insert_item(
                &mut stack,
                Self::INV_SLOT_START,
                Self::USE_ROW_SLOT_END,
                true,
            ) {
                return ItemStack::EMPTY.clone();
            }
            slot.on_quick_move_crafted(stack.clone(), clicked.clone());
        } else if slot_index == Self::INPUT_SLOT {
            if !self.insert_item(
                &mut stack,
                Self::INV_SLOT_START,
                Self::USE_ROW_SLOT_END,
                false,
            ) {
                return ItemStack::EMPTY.clone();
            }
        } else if self.accepts_input(&stack) {
            if !self.insert_item(&mut stack, Self::INPUT_SLOT, Self::RESULT_SLOT, false) {
                return ItemStack::EMPTY.clone();
            }
        } else if (Self::INV_SLOT_START..Self::INV_SLOT_END).contains(&slot_index) {
            if !self.insert_item(
                &mut stack,
                Self::USE_ROW_SLOT_START,
                Self::USE_ROW_SLOT_END,
                false,
            ) {
                return ItemStack::EMPTY.clone();
            }
        } else if (Self::USE_ROW_SLOT_START..Self::USE_ROW_SLOT_END).contains(&slot_index)
            && !self.insert_item(&mut stack, Self::INV_SLOT_START, Self::INV_SLOT_END, false)
        {
            return ItemStack::EMPTY.clone();
        }

        slot.set_stack(if stack.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            stack.clone()
        });
        slot.mark_dirty();
        self.state.slots_changed();

        if stack.item_count == clicked.item_count {
            return ItemStack::EMPTY.clone();
        }

        slot.on_take_item(player, &stack);
        if slot_index == Self::RESULT_SLOT && !stack.is_empty() {
            player.drop_item(stack, false);
        }

        clicked
    }

    fn on_closed(&mut self, _player: &dyn InventoryPlayer) -> Vec<ItemStack> {
        self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
        self.take_close_items(self.input_inventory.as_ref(), self.input_inventory.size())
    }
}

pub struct StonecutterOutputSlot {
    pub inventory: Arc<dyn Inventory>,
    pub state: Arc<StonecutterState>,
    pub index: usize,
    pub id: AtomicU8,
}

impl StonecutterOutputSlot {
    pub fn new(inventory: Arc<dyn Inventory>, state: Arc<StonecutterState>, index: usize) -> Self {
        Self {
            inventory,
            state,
            index,
            id: AtomicU8::new(0),
        }
    }
}

impl Slot for StonecutterOutputSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    // ResultContainer removes the whole output even for a right-click or single drop.
    fn take_stack(&self, _amount: u8) -> ItemStack {
        self.inventory.remove_stack(self.index)
    }

    fn on_take_item(&self, player: &dyn InventoryPlayer, stack: &ItemStack) {
        player.increment_stat(
            StatisticCategory::Crafted,
            stack.item.id as i32,
            stack.item_count as i32,
        );
        let index = self.state.selected_recipe_index.load(Ordering::Relaxed);
        if let Some(choice) = self.state.recipes_for_input().get(index as usize) {
            player.on_recipe_crafted(&choice.recipe_id);
        }
        let remaining = self.state.input_inventory.remove_stack_specific(0, 1);
        if !remaining.is_empty() {
            self.state
                .setup_result_slot(self.state.selected_recipe_index.load(Ordering::Relaxed));
        }
        self.state.slots_changed();

        let game_time = player.game_time();
        if self
            .state
            .last_sound_time
            .swap(game_time, Ordering::Relaxed)
            != game_time
        {
            player.play_block_sound(Sound::UiStonecutterTakeResult, 1.0);
        }
        self.mark_dirty();
    }

    fn can_take_items(&self, _player: &dyn InventoryPlayer) -> bool {
        self.state.is_selected_recipe_permitted()
    }

    fn can_insert(&self, _stack: &ItemStack) -> bool {
        false
    }

    fn get_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn get_cloned_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn has_stack(&self) -> bool {
        !self.inventory.get_stack(self.index).is_empty()
    }

    fn set_stack(&self, stack: ItemStack) {
        self.inventory.set_stack(self.index, stack);
    }

    fn set_stack_prev(&self, _stack: ItemStack, _previous_stack: ItemStack) {}

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_equipment::EntityEquipment;
    use pumpkin_data::data_component_impl::CustomNameImpl;
    use pumpkin_protocol::codec::recipe::{
        OwnedRecipeIngredient, OwnedRecipeResult, OwnedStonecutterRecipe,
    };

    struct Recipes(Mutex<Vec<DynamicRecipe>>);

    impl RecipeProvider for Recipes {
        fn get_dynamic_recipes(&self) -> Arc<[DynamicRecipe]> {
            Arc::from(self.0.lock().unwrap().as_slice())
        }
    }

    #[test]
    fn a_reload_keeps_the_choices_for_the_input() {
        let recipe = |output: &str| {
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: format!("test:{output}"),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".into()),
                result: OwnedRecipeResult {
                    item_id: output.into(),
                    count: 1,
                    stack: None,
                },
                permission: None,
            })
        };
        let recipes = Arc::new(Recipes(Mutex::new(vec![
            recipe("stone"),
            recipe("bricks"),
            recipe("glass"),
        ])));
        let state = StonecutterState {
            input_inventory: Arc::new(SimpleInventory::new(1)),
            output_inventory: Arc::new(SimpleInventory::new(1)),
            selected_recipe_index: AtomicI32::new(-1),
            last_input: Mutex::new(ItemStack::EMPTY.clone()),
            recipes_for_input: Mutex::default(),
            last_sound_time: AtomicI64::new(0),
            recipe_provider: Some(recipes.clone()),
        };
        state
            .input_inventory
            .set_stack(0, ItemStack::new(2, &Item::DIRT));
        state.slots_changed();

        recipes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(0);
        state.slots_changed();
        state.setup_result_slot(1);

        assert_eq!(state.output_inventory.get_stack(0).item.id, Item::BRICKS.id);
        state.selected_recipe_index.store(1, Ordering::Relaxed);
        recipes
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(0);
        assert!(!state.is_selected_recipe_permitted());
        assert!(state.output_inventory.get_stack(0).is_empty());
    }

    #[test]
    fn component_checks_preserve_advertised_button_indices() {
        let plain = ItemStack::new(1, &Item::STICK);
        let mut named = plain.clone();
        named.set_data_component(CustomNameImpl {
            name: pumpkin_util::text::TextComponent::text("Named stick"),
        });
        let recipe = |input, output: &str| {
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: format!("test:{output}"),
                group: None,
                ingredient: OwnedRecipeIngredient::Exact(input),
                result: OwnedRecipeResult::from_id_count(format!("minecraft:{output}"), 1),
                permission: None,
            })
        };
        let recipes = Arc::new(Recipes(Mutex::new(vec![
            recipe(plain, "stone"),
            recipe(named.clone(), "glass"),
        ])));
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::default(),
        ));
        let handler = StonecutterScreenHandler::new(1, &inventory, Some(recipes));
        handler.input_inventory.set_stack(0, named);
        handler.set_selected_recipe(Some(0));
        assert!(handler.output_inventory.get_stack(0).is_empty());
        handler.set_selected_recipe(Some(1));
        assert_eq!(
            handler.output_inventory.get_stack(0).item.id,
            Item::GLASS.id
        );
    }

    #[test]
    fn any_of_many_choices_can_be_selected() {
        let recipes = (0..300).map(|i| {
            DynamicRecipe::Stonecutting(OwnedStonecutterRecipe {
                recipe_id: format!("test:{i}"),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:dirt".into()),
                result: OwnedRecipeResult {
                    item_id: if i < 255 { "stone" } else { "bricks" }.into(),
                    count: 1,
                    stack: None,
                },
                permission: None,
            })
        });
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::default(),
        ));
        let provider = Arc::new(Recipes(Mutex::new(recipes.collect())));
        let handler = StonecutterScreenHandler::new(1, &inventory, Some(provider));
        handler
            .input_inventory
            .set_stack(0, ItemStack::new(1, &Item::DIRT));

        for index in [255, 256, 299] {
            handler.set_selected_recipe(Some(index));
            let output = handler.output_inventory.get_stack(0);
            assert_eq!(output.item.id, Item::BRICKS.id, "choice {index}");
        }
        handler.set_selected_recipe(None);
        assert!(handler.output_inventory.get_stack(0).is_empty());
    }

    #[test]
    fn dynamic_stonecutting_preserves_output_components() {
        let mut custom_output = ItemStack::new(2, &Item::DIAMOND);
        custom_output.set_data_component(CustomNameImpl {
            name: pumpkin_util::text::TextComponent::text("Cut Gem"),
        });
        let provider = Recipes(Mutex::new(vec![DynamicRecipe::Stonecutting(
            OwnedStonecutterRecipe {
                recipe_id: "test:cut_gem".to_string(),
                group: None,
                ingredient: OwnedRecipeIngredient::Simple("minecraft:stick".to_string()),
                result: OwnedRecipeResult::from_stack(custom_output.clone()),
                permission: None,
            },
        )]));

        let choices = get_stonecutter_recipes(&ItemStack::new(1, &Item::STICK), Some(&provider));
        assert_eq!(choices.len(), 1);
        let assembled = choices[0].assemble();
        assert_eq!(assembled.item.id, Item::DIAMOND.id);
        assert_eq!(assembled.item_count, 2);
        assert!(assembled.are_items_and_components_equal(&custom_output));
    }
}
