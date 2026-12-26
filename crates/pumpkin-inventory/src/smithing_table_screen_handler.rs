use std::any::Any;
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicI32, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use crate::crafting::recipe_provider::RecipeProvider;
use crate::player::player_inventory::PlayerInventory;
use crate::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenProperty,
};
use crate::slot::Slot;
use crate::window_property::PropertyDelegate;

use crate::inventory::Inventory;
use crate::inventory::SimpleInventory;
use pumpkin_data::data_component_impl::{
    BundleContentsImpl, ChargedProjectilesImpl, ContainerImpl, ProvidesTrimMaterialImpl, TrimImpl,
};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::{ItemStack, MAX_NBT_COUNT};
use pumpkin_data::recipes::{
    RECIPES_SMITHING_TRANSFORM, RECIPES_SMITHING_TRIM, RecipeIngredientTypes,
    get_smithing_transform_recipe, get_smithing_trim_recipe,
};
use pumpkin_data::screen::WindowType;
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_data::tag::{RegistryKey, get_tag_ids};
use pumpkin_data::trim_material::TrimMaterial;
use pumpkin_data::trim_pattern::TrimPattern;
use pumpkin_data::world::WorldEvent;
use pumpkin_protocol::codec::recipe::{DynamicRecipe, OwnedRecipeIngredient};
use pumpkin_protocol::java::server::play::SlotActionType;

#[must_use]
pub fn smithing_property_sets(recipes: &[DynamicRecipe]) -> [Vec<u16>; 3] {
    let mut sets = std::array::from_fn::<_, 3, _>(|_| BTreeSet::new());
    for ingredients in RECIPES_SMITHING_TRANSFORM
        .iter()
        .map(|r| [&r.template, &r.base, &r.addition])
        .chain(
            RECIPES_SMITHING_TRIM
                .iter()
                .map(|r| [&r.template, &r.base, &r.addition]),
        )
    {
        for (set, ingredient) in sets.iter_mut().zip(ingredients) {
            match ingredient {
                RecipeIngredientTypes::Simple(id) => add_smithing_items(set, [*id]),
                RecipeIngredientTypes::Tagged(tag) => add_smithing_tag(set, tag),
                RecipeIngredientTypes::OneOf(ids) => add_smithing_items(set, ids.iter().copied()),
            }
        }
    }
    for recipe in recipes {
        let ingredients = match recipe {
            DynamicRecipe::SmithingTransform(r) => {
                [r.template.as_ref(), Some(&r.base), r.addition.as_ref()]
            }
            DynamicRecipe::SmithingTrim(r) => [Some(&r.template), Some(&r.base), Some(&r.addition)],
            _ => continue,
        };
        for (set, ingredient) in sets.iter_mut().zip(ingredients) {
            match ingredient {
                Some(OwnedRecipeIngredient::Simple(id)) => add_smithing_items(set, [id.as_str()]),
                Some(OwnedRecipeIngredient::Tagged(tag)) => add_smithing_tag(set, tag),
                Some(OwnedRecipeIngredient::OneOf(ids)) => {
                    add_smithing_items(set, ids.iter().map(String::as_str));
                }
                None => {}
            }
        }
    }
    sets.map(|set| set.into_iter().collect())
}

fn add_smithing_tag(items: &mut BTreeSet<u16>, tag: &str) {
    if let Some(ids) = get_tag_ids(RegistryKey::Item, tag.trim_start_matches('#')) {
        items.extend(ids);
    }
}

fn add_smithing_items<'a>(items: &mut BTreeSet<u16>, ids: impl IntoIterator<Item = &'a str>) {
    items.extend(
        ids.into_iter()
            .filter_map(|id| Item::from_registry_key(id).map(|item| item.id)),
    );
}

pub struct SmithingErrorDelegate(Arc<AtomicI32>);

impl PropertyDelegate for SmithingErrorDelegate {
    fn get_property(&self, index: i32) -> i32 {
        if index == 0 {
            self.0.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    fn set_property(&self, index: i32, value: i32) {
        if index == 0 {
            self.0.store(value, Ordering::Relaxed);
        }
    }

    fn get_properties_size(&self) -> i32 {
        1
    }
}

struct SmithingInputSlot {
    inventory: Arc<dyn Inventory>,
    index: usize,
    id: AtomicU8,
    allowed: Vec<u16>,
}

impl Slot for SmithingInputSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    fn can_insert(&self, stack: &ItemStack) -> bool {
        self.allowed.binary_search(&stack.item.id).is_ok()
    }

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}

pub struct SmithingTableScreenHandler {
    behaviour: ScreenHandlerBehaviour,
    access_check: Option<Box<dyn Fn() -> bool + Send + Sync>>,
    pub input_inventory: Arc<SimpleInventory>,
    pub output_inventory: Arc<SimpleInventory>,
    pub has_recipe_error: Arc<AtomicI32>,
    output_slot: Arc<SmithingOutputSlot>,
}

impl SmithingTableScreenHandler {
    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        recipe_provider: Option<Arc<dyn RecipeProvider>>,
    ) -> Self {
        let behaviour = ScreenHandlerBehaviour::new(sync_id, Some(WindowType::Smithing));
        let input_inventory = Arc::new(SimpleInventory::new(3));
        let output_inventory = Arc::new(SimpleInventory::new(1));
        let has_recipe_error = Arc::new(AtomicI32::new(0));

        // SmithingMenu captures the filters at open, but assembles from live recipes.
        let sets = smithing_property_sets(
            &recipe_provider
                .as_deref()
                .map_or_else(Vec::new, RecipeProvider::get_dynamic_recipes),
        );
        let output_slot = Arc::new(SmithingOutputSlot {
            inventory: output_inventory.clone(),
            input_inventory: input_inventory.clone(),
            id: AtomicU8::new(0),
            recipe_provider,
            recipe_used: Mutex::new(None),
            click_recipe: Mutex::new(None),
            crafted_recipes: Mutex::new(Vec::new()),
            has_recipe_error: has_recipe_error.clone(),
        });

        let mut handler = Self {
            behaviour,
            access_check: None,
            input_inventory,
            output_inventory,
            has_recipe_error: has_recipe_error.clone(),
            output_slot,
        };

        for (index, allowed) in sets.into_iter().enumerate() {
            handler.add_slot(Arc::new(SmithingInputSlot {
                inventory: handler.input_inventory.clone(),
                index,
                allowed,
                id: AtomicU8::new(0),
            }));
        }
        handler.add_slot(handler.output_slot.clone());

        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&player_inventory);
        handler.add_property(ScreenProperty::new(
            Arc::new(SmithingErrorDelegate(has_recipe_error)),
            0,
        ));

        handler
    }

    #[must_use]
    pub fn with_access_check(mut self, check: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.access_check = Some(Box::new(check));
        self
    }

    fn can_move_into_input_slots(&self, stack: &ItemStack) -> bool {
        self.behaviour.slots[..3]
            .iter()
            .any(|slot| !slot.has_stack() && slot.can_insert(stack))
    }

    #[must_use]
    pub fn recipe_used(&self) -> Option<String> {
        self.output_slot
            .recipe_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn update_output(&self) {
        self.output_slot.update_output();
    }

    /// Restrict repeated result takes to the recipe approved by the plugin event.
    pub fn limit_click_to_recipe(&self, recipe_id: String) {
        *self
            .output_slot
            .click_recipe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(recipe_id);
    }

    /// Drain recipe awards after releasing the menu lock.
    pub fn take_crafted_recipes(&self) -> Vec<String> {
        std::mem::take(
            &mut *self
                .output_slot
                .crafted_recipes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl ScreenHandler for SmithingTableScreenHandler {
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

    fn can_use(&self, _player: &dyn InventoryPlayer) -> bool {
        self.access_check.as_ref().is_none_or(|check| check())
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        let may_change_inputs = action_type != SlotActionType::QuickMove
            && (slot_index != 3
                || matches!(
                    action_type,
                    SlotActionType::PickupAll | SlotActionType::QuickCraft
                ));
        self.internal_on_slot_click(slot_index, button, action_type, player);
        self.output_slot
            .click_recipe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if may_change_inputs {
            self.update_output();
        }
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let Some(slot) = self.get_behaviour().slots.get(slot_index as usize).cloned() else {
            return ItemStack::EMPTY.clone();
        };
        if !slot.has_stack() || (slot_index == 3 && !slot.can_take_items(player)) {
            return ItemStack::EMPTY.clone();
        }

        let mut stack = slot.get_cloned_stack();
        let clicked = stack.clone();
        match slot_index.cmp(&3) {
            std::cmp::Ordering::Equal => {
                if !self.insert_item(&mut stack, 4, 40, true) {
                    return ItemStack::EMPTY.clone();
                }
                slot.on_quick_move_crafted(stack.clone(), clicked.clone());
            }
            std::cmp::Ordering::Less => {
                if !self.insert_item(&mut stack, 4, 40, false) {
                    return ItemStack::EMPTY.clone();
                }
            }
            std::cmp::Ordering::Greater => {
                if self.can_move_into_input_slots(&stack) && (4..40).contains(&slot_index) {
                    if !self.insert_item(&mut stack, 0, 3, false) {
                        return ItemStack::EMPTY.clone();
                    }
                } else if (4..31).contains(&slot_index) {
                    if !self.insert_item(&mut stack, 31, 40, false) {
                        return ItemStack::EMPTY.clone();
                    }
                } else if (31..40).contains(&slot_index)
                    && !self.insert_item(&mut stack, 4, 31, false)
                {
                    return ItemStack::EMPTY.clone();
                }
            }
        }

        slot.set_stack(if stack.is_empty() {
            ItemStack::EMPTY.clone()
        } else {
            stack.clone()
        });
        slot.mark_dirty();

        if stack.item_count == clicked.item_count {
            return ItemStack::EMPTY.clone();
        }

        slot.on_take_item(player, &stack);
        if slot_index != 3 {
            self.update_output();
        }

        clicked
    }

    fn on_closed(&mut self, player: &dyn InventoryPlayer) {
        self.default_on_closed(player);
        self.drop_inventory(player, self.input_inventory.clone());
    }
}

struct SmithingOutputSlot {
    inventory: Arc<SimpleInventory>,
    input_inventory: Arc<SimpleInventory>,
    id: AtomicU8,
    recipe_provider: Option<Arc<dyn RecipeProvider>>,
    recipe_used: Mutex<Option<String>>,
    click_recipe: Mutex<Option<String>>,
    crafted_recipes: Mutex<Vec<String>>,
    has_recipe_error: Arc<AtomicI32>,
}

impl SmithingOutputSlot {
    fn update_output(&self) {
        let [template, base, addition] =
            std::array::from_fn(|slot| self.input_inventory.get_stack(slot));
        let (recipe, result) = self
            .find_recipe(&template, &base, &addition)
            .map_or((None, ItemStack::EMPTY.clone()), |(id, stack)| {
                (Some(id), stack)
            });
        let error =
            result.is_empty() && !template.is_empty() && !base.is_empty() && !addition.is_empty();
        *self
            .recipe_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = recipe;
        self.inventory.set_stack(0, result);
        self.has_recipe_error
            .store(i32::from(error), Ordering::Relaxed);
    }

    fn find_recipe(
        &self,
        template: &ItemStack,
        base: &ItemStack,
        addition: &ItemStack,
    ) -> Option<(String, ItemStack)> {
        if base.is_empty() {
            return None;
        }

        // Splitting the last item leaves its type on a zero-count stack.
        let complete = !template.is_empty() && !addition.is_empty();
        if complete
            && let Some(recipe) =
                get_smithing_transform_recipe(template.item, base.item, addition.item)
        {
            let mut result = ItemStack::from(&recipe.result);
            for (id, value) in recipe.result.components {
                result.patch.push((*id, Some(value.clone_dyn())));
            }
            return Some((recipe.recipe_id.to_owned(), Self::transform(base, result)));
        }
        // Datapack transforms historically take priority over built-in trims.
        let builtin_trim = complete
            .then(|| get_smithing_trim_recipe(template.item, base.item, addition.item))
            .flatten();

        let matches = |ingredient: &Option<OwnedRecipeIngredient>, stack: &ItemStack| {
            ingredient.as_ref().map_or(stack.is_empty(), |i| {
                !stack.is_empty() && i.match_item(stack.item)
            })
        };
        let recipes = self
            .recipe_provider
            .as_deref()
            .map_or_else(Vec::new, RecipeProvider::get_dynamic_recipes);
        for recipe in recipes {
            match recipe {
                DynamicRecipe::SmithingTransform(r)
                    if matches(&r.template, template)
                        && r.base.match_item(base.item)
                        && matches(&r.addition, addition) =>
                {
                    return Some((r.recipe_id, Self::transform(base, r.result)));
                }
                DynamicRecipe::SmithingTrim(r)
                    if builtin_trim.is_none()
                        && complete
                        && r.template.match_item(template.item)
                        && r.base.match_item(base.item)
                        && r.addition.match_item(addition.item) =>
                {
                    return Some((r.recipe_id, Self::apply_trim(base, addition, r.pattern)));
                }
                _ => {}
            }
        }
        let recipe = builtin_trim?;
        let pattern = TrimPattern::from_name(recipe.pattern)?;
        Some((
            recipe.recipe_id.to_owned(),
            Self::apply_trim(base, addition, pattern),
        ))
    }

    fn transform(base: &ItemStack, template: ItemStack) -> ItemStack {
        let mut result = base.transmute_copy(template.item, template.item_count);
        for (id, value) in template.patch {
            result.patch.retain(|(key, _)| *key != id);
            result.patch.push((id, value));
        }
        // ItemStackTemplate.apply removes redundant overrides against the new prototype.
        result.patch.retain(|(id, value)| {
            let default = template.item.components.iter().find(|(key, _)| key == id);
            match (default, value) {
                (Some((_, original)), Some(component)) => !component.equal(*original),
                (None, None) => false,
                _ => true,
            }
        });
        if Self::valid_result(&result) {
            result
        } else {
            ItemStack::EMPTY.clone()
        }
    }

    fn valid_result(stack: &ItemStack) -> bool {
        let fits = |item: &ItemStack| item.item_count <= item.get_max_stack_size();
        let limit = stack.get_max_stack_size();
        !stack.is_empty()
            && (1..=MAX_NBT_COUNT).contains(&limit)
            && fits(stack)
            && !(limit > 1 && stack.get_max_damage().is_some())
            && !stack.is_broken()
            && stack
                .get_data_component::<ContainerImpl>()
                .is_none_or(|c| c.items.iter().all(|(_, item)| fits(item)))
            && stack
                .get_data_component::<BundleContentsImpl>()
                .is_none_or(|b| b.items.iter().all(fits) && b.has_valid_weight())
            && stack
                .get_data_component::<ChargedProjectilesImpl>()
                .is_none_or(|p| {
                    p.projectiles
                        .iter()
                        .all(|nbt| ItemStack::read_item_stack(nbt).as_ref().is_some_and(fits))
                })
    }

    fn apply_trim(base: &ItemStack, addition: &ItemStack, pattern: TrimPattern) -> ItemStack {
        let Some(material) = addition
            .get_data_component::<ProvidesTrimMaterialImpl>()
            .and_then(|provides| TrimMaterial::from_name(&provides.material))
        else {
            return ItemStack::EMPTY.clone();
        };
        if base.get_data_component::<TrimImpl>().is_some_and(|trim| {
            trim.material_enum() == Some(material) && trim.pattern_enum() == Some(pattern)
        }) {
            return ItemStack::EMPTY.clone();
        }
        let mut result = base.copy_with_count(1);
        result.set_data_component(TrimImpl::new(material, pattern));
        result
    }
}

impl Slot for SmithingOutputSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        0
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    fn on_take_item(&self, player: &dyn InventoryPlayer, stack: &ItemStack) {
        player.increment_stat(
            StatisticCategory::Crafted,
            stack.item.id as i32,
            stack.item_count as i32,
        );
        let recipe = self
            .recipe_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(id) = recipe {
            self.crafted_recipes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(id);
        }
        for slot in 0..3 {
            if !self.input_inventory.get_stack(slot).is_empty() {
                self.input_inventory.remove_stack_specific(slot, 1);
            }
        }
        self.update_output();
        player.sync_container_world_event(WorldEvent::SoundSmithingTableUsed);
        self.mark_dirty();
    }

    fn can_insert(&self, _stack: &ItemStack) -> bool {
        false
    }

    fn can_take_items(&self, _player: &dyn InventoryPlayer) -> bool {
        let approved = self
            .click_recipe
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        approved.as_ref().is_none_or(|id| {
            self.recipe_used
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
                == Some(id)
        })
    }

    fn take_stack(&self, _amount: u8) -> ItemStack {
        self.inventory.remove_stack(0)
    }

    fn can_take_for_pick_all(&self) -> bool {
        false
    }

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity_equipment::EntityEquipment;
    use pumpkin_data::Enchantment;
    use pumpkin_data::data_component_impl::{DamageImpl, EquipmentSlot};
    use pumpkin_data::sound::Sound;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_protocol::codec::recipe::{OwnedSmithingTransformRecipe, OwnedSmithingTrimRecipe};
    use pumpkin_protocol::java::client::play::{
        CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
        CSetPlayerInventory, CSetSelectedSlot,
    };

    struct TestPlayer {
        inventory: Arc<PlayerInventory>,
        drops: Mutex<Vec<u8>>,
    }

    impl InventoryPlayer for TestPlayer {
        fn as_any(&self) -> &dyn Any {
            self
        }
        fn drop_item(&self, item: ItemStack, _retain_ownership: bool) {
            self.drops.lock().unwrap().push(item.item_count);
        }

        fn get_inventory(&self) -> Arc<PlayerInventory> {
            self.inventory.clone()
        }
        fn has_infinite_materials(&self) -> bool {
            false
        }
        fn is_creative(&self) -> bool {
            false
        }
        fn experience_level(&self) -> i32 {
            0
        }
        fn add_experience_levels(&self, _levels: i32) {}
        fn enchantment_seed(&self) -> i32 {
            0
        }
        fn set_enchantment_seed(&self, _seed: i32) {}
        fn enqueue_inventory_packet(
            &self,
            _packet: &CSetContainerContent,
            _window_type: Option<WindowType>,
        ) {
        }
        fn enqueue_slot_packet(
            &self,
            _packet: &CSetContainerSlot,
            _window_type: Option<WindowType>,
            _total_slots: usize,
        ) {
        }
        fn enqueue_cursor_packet(&self, _packet: &CSetCursorItem) {}
        fn enqueue_property_packet(
            &self,
            _packet: &CSetContainerProperty,
            _window_type: Option<WindowType>,
        ) {
        }
        fn enqueue_slot_set_packet(&self, _packet: &CSetPlayerInventory) {}
        fn enqueue_set_held_item_packet(&self, _packet: &CSetSelectedSlot) {}
        fn enqueue_equipment_change(&self, _slot: &EquipmentSlot, _stack: &ItemStack) {}
        fn award_experience(&self, _amount: i32) {}
        fn increment_stat(&self, _category: StatisticCategory, _stat_id: i32, _amount: i32) {}
        fn play_block_sound(&self, _sound: Sound, _pitch: f32) {}
    }

    struct Recipes(Mutex<Vec<DynamicRecipe>>);

    impl RecipeProvider for Recipes {
        fn get_dynamic_recipes(&self) -> Vec<DynamicRecipe> {
            self.0.lock().unwrap().clone()
        }
    }

    fn player() -> TestPlayer {
        let inventory = Arc::new(PlayerInventory::new(
            Arc::new(Mutex::new(EntityEquipment::new())),
            Arc::new(rustc_hash::FxHashMap::default()),
        ));
        TestPlayer {
            inventory,
            drops: Mutex::default(),
        }
    }

    fn menu(recipes: Vec<DynamicRecipe>) -> SmithingTableScreenHandler {
        SmithingTableScreenHandler::new(
            1,
            &player().inventory,
            Some(Arc::new(Recipes(Mutex::new(recipes)))),
        )
    }

    fn ingredient(id: &str) -> OwnedRecipeIngredient {
        OwnedRecipeIngredient::Simple(format!("minecraft:{id}"))
    }

    #[test]
    fn smithing_spent_ingredients_cannot_upgrade_a_second_item() {
        for (template, base, addition, id) in [
            (
                &Item::NETHERITE_UPGRADE_SMITHING_TEMPLATE,
                &Item::DIAMOND_SWORD,
                &Item::NETHERITE_INGOT,
                "minecraft:netherite_sword_smithing",
            ),
            (
                &Item::SENTRY_ARMOR_TRIM_SMITHING_TEMPLATE,
                &Item::DIAMOND_CHESTPLATE,
                &Item::GOLD_INGOT,
                "minecraft:sentry_armor_trim_smithing_template_smithing_trim",
            ),
        ] {
            let player = player();
            let mut handler = SmithingTableScreenHandler::new(1, &player.inventory, None);
            for (slot, item) in [template, base, addition].into_iter().enumerate() {
                handler
                    .input_inventory
                    .set_stack(slot, ItemStack::new(1, item));
            }
            handler.update_output();
            assert_eq!(handler.recipe_used().as_deref(), Some(id));
            handler.on_slot_click(3, 0, SlotActionType::QuickMove, &player);
            assert!(handler.recipe_used().is_none());
            assert_eq!(handler.take_crafted_recipes(), [id]);
            assert!(handler.input_inventory.is_empty());
            handler
                .input_inventory
                .set_stack(1, ItemStack::new(1, base));
            handler.update_output();
            assert!(handler.output_inventory.get_stack(0).is_empty());
        }
    }

    fn planks() -> DynamicRecipe {
        DynamicRecipe::SmithingTransform(OwnedSmithingTransformRecipe {
            recipe_id: "test:planks".into(),
            template: None,
            base: ingredient("stick"),
            addition: None,
            result: ItemStack::new(4, &Item::OAK_PLANKS),
        })
    }

    #[test]
    fn smithing_takes_whole_results_and_repeats_control_drop() {
        let player = player();
        let mut handler = SmithingTableScreenHandler::new(
            1,
            &player.inventory,
            Some(Arc::new(Recipes(Mutex::new(vec![planks()])))),
        );
        handler
            .input_inventory
            .set_stack(1, ItemStack::new(4, &Item::STICK));
        handler.update_output();
        handler.on_slot_click(3, 1, SlotActionType::Pickup, &player);
        assert_eq!(handler.behaviour.cursor_stack.lock().unwrap().item_count, 4);
        handler.on_slot_click(4, 0, SlotActionType::Pickup, &player);
        handler.on_slot_click(3, 0, SlotActionType::Throw, &player);
        assert_eq!(*player.drops.lock().unwrap(), [4]);
        handler.on_slot_click(3, 1, SlotActionType::Throw, &player);
        assert_eq!(*player.drops.lock().unwrap(), [4, 4, 4]);
        assert!(handler.input_inventory.is_empty());
        assert_eq!(handler.take_crafted_recipes(), ["test:planks"; 4]);
    }

    #[test]
    fn smithing_bulk_click_stops_when_recipe_changes() {
        for action in [SlotActionType::QuickMove, SlotActionType::Throw] {
            let player = player();
            let first = OwnedSmithingTransformRecipe {
                recipe_id: "test:with_addition".into(),
                template: None,
                base: ingredient("stick"),
                addition: Some(ingredient("gold_ingot")),
                result: ItemStack::new(4, &Item::OAK_PLANKS),
            };
            let mut handler = SmithingTableScreenHandler::new(
                1,
                &player.inventory,
                Some(Arc::new(Recipes(Mutex::new(vec![
                    DynamicRecipe::SmithingTransform(first),
                    planks(),
                ])))),
            );
            handler
                .input_inventory
                .set_stack(1, ItemStack::new(3, &Item::STICK));
            handler
                .input_inventory
                .set_stack(2, ItemStack::new(1, &Item::GOLD_INGOT));
            handler.update_output();
            handler.limit_click_to_recipe("test:with_addition".into());
            handler.on_slot_click(3, 1, action.clone(), &player);
            assert_eq!(handler.take_crafted_recipes(), ["test:with_addition"]);
            assert_eq!(handler.input_inventory.get_stack(1).item_count, 2);
            assert_eq!(handler.recipe_used().as_deref(), Some("test:planks"));
            handler.limit_click_to_recipe("test:planks".into());
            handler.on_slot_click(3, 1, action.clone(), &player);
            assert_eq!(handler.take_crafted_recipes(), ["test:planks"; 2]);

            // With no SmithItemEvent handler, vanilla's same-output repetition is preserved.
            handler
                .input_inventory
                .set_stack(1, ItemStack::new(3, &Item::STICK));
            handler
                .input_inventory
                .set_stack(2, ItemStack::new(1, &Item::GOLD_INGOT));
            handler.update_output();
            handler.on_slot_click(3, 1, action, &player);
            assert_eq!(
                handler.take_crafted_recipes(),
                ["test:with_addition", "test:planks", "test:planks"]
            );
        }
    }

    #[test]
    fn smithing_quick_move_clears_preview_when_base_is_removed() {
        let player = player();
        let mut handler = SmithingTableScreenHandler::new(
            1,
            &player.inventory,
            Some(Arc::new(Recipes(Mutex::new(vec![planks()])))),
        );
        handler
            .input_inventory
            .set_stack(1, ItemStack::new(1, &Item::STICK));
        handler.update_output();
        assert!(handler.recipe_used().is_some());
        handler.quick_move(&player, 1);
        assert!(handler.output_inventory.is_empty());
        assert!(handler.recipe_used().is_none());
    }

    #[test]
    fn smithing_open_slots_keep_filters_but_use_reloaded_recipes() {
        let provider = Arc::new(Recipes(Mutex::new(vec![planks()])));
        let player = player();
        let open = || SmithingTableScreenHandler::new(1, &player.inventory, Some(provider.clone()));
        let handler = open();
        let stick = ItemStack::new(1, &Item::STICK);
        provider.0.lock().unwrap().clear();
        assert!(handler.can_move_into_input_slots(&stick));
        assert!(!open().can_move_into_input_slots(&stick));
        handler.input_inventory.set_stack(1, stick);
        handler.update_output();
        assert!(handler.output_inventory.is_empty());
    }

    #[test]
    fn smithing_validates_the_merged_result() {
        for result in [
            ItemStack::new(2, &Item::NETHERITE_SWORD),
            ItemStack::new(1, &Item::WOODEN_SWORD),
        ] {
            let handler = menu(vec![DynamicRecipe::SmithingTransform(
                OwnedSmithingTransformRecipe {
                    recipe_id: "test:invalid".into(),
                    template: None,
                    base: ingredient("diamond_sword"),
                    addition: None,
                    result,
                },
            )]);
            let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
            sword.set_damage(100);
            handler.input_inventory.set_stack(1, sword);
            handler.update_output();
            assert!(handler.output_inventory.get_stack(0).is_empty());
        }
    }

    #[test]
    fn smithing_transform_matches_empty_optional_slots_and_keeps_damage() {
        let handler = menu(vec![DynamicRecipe::SmithingTransform(
            OwnedSmithingTransformRecipe {
                recipe_id: "test:upgrade".into(),
                template: None,
                base: ingredient("diamond_sword"),
                addition: None,
                result: ItemStack::new(1, &Item::NETHERITE_SWORD),
            },
        )]);
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        sword.add_enchantment(&Enchantment::SHARPNESS, 3);
        sword.set_data_component(DamageImpl { damage: 37 });
        handler.input_inventory.set_stack(1, sword);
        handler.update_output();
        let result = handler.output_inventory.get_stack(0);
        assert_eq!(result.item, &Item::NETHERITE_SWORD);
        assert_eq!(result.get_enchantment_level(&Enchantment::SHARPNESS), 3);
        assert_eq!(
            result.get_data_component::<DamageImpl>().unwrap().damage,
            37
        );
        handler
            .input_inventory
            .set_stack(2, ItemStack::new(1, &Item::IRON_INGOT));
        handler.update_output();
        assert!(handler.output_inventory.get_stack(0).is_empty());
        assert_eq!(handler.has_recipe_error.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn smithing_result_components_override_base_components() {
        let mut result = ItemStack::new(1, &Item::NETHERITE_SWORD);
        result.set_data_component(DamageImpl { damage: 5 });
        let handler = menu(vec![DynamicRecipe::SmithingTransform(
            OwnedSmithingTransformRecipe {
                recipe_id: "test:upgrade".into(),
                template: None,
                base: ingredient("diamond_sword"),
                addition: None,
                result,
            },
        )]);
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        sword.set_data_component(DamageImpl { damage: 37 });
        handler.input_inventory.set_stack(1, sword);
        handler.update_output();
        let result = handler.output_inventory.get_stack(0);
        assert_eq!(result.get_data_component::<DamageImpl>().unwrap().damage, 5);
        assert!(!handler.get_behaviour().slots[3].can_take_for_pick_all());
    }

    #[test]
    fn smithing_datapack_transform_precedes_builtin_trim() {
        let handler = menu(vec![DynamicRecipe::SmithingTransform(
            OwnedSmithingTransformRecipe {
                recipe_id: "test:transform".into(),
                template: Some(ingredient("sentry_armor_trim_smithing_template")),
                base: ingredient("diamond_chestplate"),
                addition: Some(ingredient("gold_ingot")),
                result: ItemStack::new(1, &Item::NETHERITE_CHESTPLATE),
            },
        )]);
        for (index, item) in [
            &Item::SENTRY_ARMOR_TRIM_SMITHING_TEMPLATE,
            &Item::DIAMOND_CHESTPLATE,
            &Item::GOLD_INGOT,
        ]
        .into_iter()
        .enumerate()
        {
            handler
                .input_inventory
                .set_stack(index, ItemStack::new(1, item));
        }
        handler.update_output();
        assert_eq!(
            handler.output_inventory.get_stack(0).item,
            &Item::NETHERITE_CHESTPLATE
        );
        assert_eq!(handler.recipe_used().as_deref(), Some("test:transform"));
    }

    #[test]
    fn smithing_uses_first_matching_recipe_even_if_the_trim_is_unchanged() {
        let handler = menu(vec![
            DynamicRecipe::SmithingTrim(OwnedSmithingTrimRecipe {
                recipe_id: "test:trim".into(),
                template: ingredient("stick"),
                base: ingredient("diamond_chestplate"),
                addition: ingredient("gold_ingot"),
                pattern: TrimPattern::Sentry,
            }),
            DynamicRecipe::SmithingTransform(OwnedSmithingTransformRecipe {
                recipe_id: "test:later".into(),
                template: Some(ingredient("stick")),
                base: ingredient("diamond_chestplate"),
                addition: Some(ingredient("gold_ingot")),
                result: ItemStack::new(1, &Item::STONE),
            }),
        ]);
        for (index, item) in [&Item::STICK, &Item::DIAMOND_CHESTPLATE, &Item::GOLD_INGOT]
            .into_iter()
            .enumerate()
        {
            handler
                .input_inventory
                .set_stack(index, ItemStack::new(1, item));
        }
        handler.update_output();
        let result = handler.output_inventory.get_stack(0);
        assert_eq!(
            result.get_data_component::<TrimImpl>().unwrap().pattern,
            NbtTag::String("minecraft:sentry".into()),
        );
        handler.input_inventory.set_stack(1, result);
        handler.update_output();
        assert!(handler.output_inventory.get_stack(0).is_empty());
        assert_eq!(handler.has_recipe_error.load(Ordering::Relaxed), 1);
    }
}
