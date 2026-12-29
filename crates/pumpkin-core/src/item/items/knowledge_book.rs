use std::any::Any;

use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use pumpkin_data::data_component_impl::{CustomDataImpl, RecipesImpl};
use pumpkin_data::item::Item;
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::recipe::DynamicRecipe;
use pumpkin_protocol::java::client::play::CRecipeBookAddFiltered;
use pumpkin_util::Hand;

pub struct KnowledgeBookItem;
pub struct DiscFragmentItem;

impl ItemMetadata for KnowledgeBookItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::KNOWLEDGE_BOOK.id])
    }
}

fn dynamic_recipe_id(recipe: &DynamicRecipe) -> &str {
    recipe.recipe_id().unwrap_or_else(|| match recipe {
        DynamicRecipe::Crafting(
            pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shaped { result, .. }
            | pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Shapeless { result, .. }
            | pumpkin_protocol::codec::recipe::OwnedCraftingRecipe::Transmute { result, .. },
        ) => &result.item_id,
        _ => "",
    })
}

impl ItemBehaviour for KnowledgeBookItem {
    fn normal_use(&self, item: &Item, player: &Player) {
        let (yaw, pitch) = player.rotation();
        self.normal_use_with_hand(item, player, yaw, pitch, Hand::Right);
    }

    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        _yaw: f32,
        _pitch: f32,
        hand: Hand,
    ) {
        let mut held = player.inventory().get_stack_in_hand(hand);
        if held.is_empty() || held.item.id != Item::KNOWLEDGE_BOOK.id {
            return;
        }

        let mut recipe_ids: Vec<String> = held
            .get_data_component::<RecipesImpl>()
            .map(|r| r.recipes.iter().map(ToString::to_string).collect())
            .unwrap_or_default();

        if recipe_ids.is_empty()
            && let Some(custom) = held.get_data_component::<CustomDataImpl>()
            && let Some(list) = custom
                .data
                .get_list("Recipes")
                .or_else(|| custom.data.get_list("recipes"))
        {
            for tag in list {
                if let NbtTag::String(s) = tag {
                    recipe_ids.push(s.to_string());
                }
            }
        }

        held.decrement_unless_creative(player.gamemode.load(), 1);
        player.inventory().set_stack_in_hand(hand, held.clone());
        let slot_index = match hand {
            Hand::Right => player.inventory().get_selected_slot() as usize,
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        };
        player.sync_hand_slot(slot_index, held);

        if recipe_ids.is_empty() {
            return;
        }

        let Some(server) = player.world().server.upgrade() else {
            return;
        };
        let all_recipes = server.recipe_manager.get_dynamic_recipes_internal();
        let mut valid_ids = Vec::with_capacity(recipe_ids.len());

        for recipe_id in &recipe_ids {
            let normalized = crate::server::recipe::normalize_recipe_id(recipe_id);
            if !server.recipe_manager.recipe_exists(&normalized) {
                tracing::error!("Invalid recipe: {recipe_id}");
                return;
            }
            let allowed = all_recipes
                .iter()
                .find(|r| {
                    let id = dynamic_recipe_id(r);
                    !id.is_empty() && crate::server::recipe::normalize_recipe_id(id) == normalized
                })
                .is_none_or(|r| {
                    crate::server::recipe::can_player_use_dynamic_recipe(r, &server, player)
                });
            if allowed {
                valid_ids.push(normalized);
            }
        }

        if let Some(player_arc) = player.world().get_player_by_uuid(player.gameprofile.id) {
            player_arc.discover_recipes(&server, &valid_ids);
        } else {
            let mut visibility = vec![false; all_recipes.len()];
            for normalized in &valid_ids {
                if let Some(idx) = all_recipes.iter().position(|r| {
                    let id = dynamic_recipe_id(r);
                    !id.is_empty() && crate::server::recipe::normalize_recipe_id(id) == *normalized
                }) {
                    visibility[idx] = true;
                }
            }
            let target_set: rustc_hash::FxHashSet<&str> =
                valid_ids.iter().map(String::as_str).collect();
            let disabled_vanilla = server.recipe_manager.get_disabled_vanilla_recipes();
            let vanilla_mask =
                pumpkin_protocol::java::client::play::build_vanilla_visibility_mask(|id| {
                    !disabled_vanilla.is_disabled(id) && target_set.contains(id)
                });
            let packet = CRecipeBookAddFiltered::new(false, &all_recipes, &visibility)
                .with_vanilla_visibility(&vanilla_mask);
            player.try_send_client_packet(&packet);
        }
        player.increment_stat(
            StatisticCategory::Used,
            i32::from(Item::KNOWLEDGE_BOOK.id),
            1,
        );
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl ItemMetadata for DiscFragmentItem {
    fn ids() -> Box<[u16]> {
        Box::new([Item::DISC_FRAGMENT_5.id])
    }
}

impl ItemBehaviour for DiscFragmentItem {
    fn as_any(&self) -> &dyn Any {
        self
    }
}
