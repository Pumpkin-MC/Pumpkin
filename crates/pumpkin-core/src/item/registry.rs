use crate::block::placement::PlacementSource;
use crate::block::registry::BlockActionResult;
use crate::entity::EntityBase;
use crate::entity::mob::equipment::equip_on_target;
use crate::entity::player::Player;
use crate::item::items::dye::DyeItem;
use crate::item::items::glowing_ink_sac::GlowingInkSacItem;
use crate::item::items::honeycomb::HoneyCombItem;
use crate::item::items::ink_sac::InkSacItem;
use crate::server::Server;
use pumpkin_data::Block;
use pumpkin_data::BlockDirection;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::Hand;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use rustc_hash::FxHashMap;
use std::sync::Arc;

use super::{ItemBehaviour, ItemMetadata};

pub(crate) const fn should_try_block_placement(result: &BlockActionResult) -> bool {
    matches!(result, BlockActionResult::Pass)
}

// These blocks award their own interaction statistics. Only a successful item fallback counts as use.
pub(crate) fn should_defer_use_on_stat(target: &Block) -> bool {
    use pumpkin_data::tag::{self, Taggable};
    target == &Block::DECORATED_POT
        || target == &Block::COMPOSTER
        || target == &Block::VAULT
        || target == &Block::CHISELED_BOOKSHELF
        || target.has_built_in_tag(&tag::Block::MINECRAFT_WOODEN_SHELVES)
}

pub(crate) enum SignApplicator<'a> {
    Wax(&'a HoneyCombItem),
    Glow(&'a GlowingInkSacItem),
    Ink(&'a InkSacItem),
    Dye(&'a DyeItem),
}

#[derive(Default)]
pub struct ItemRegistry {
    items: FxHashMap<u16, Arc<dyn ItemBehaviour>>,
}

impl ItemRegistry {
    pub fn register<T: ItemBehaviour + ItemMetadata + 'static>(&mut self, item: T) {
        let val = Arc::new(item);
        self.items.reserve(T::ids().len());
        for i in T::ids() {
            self.items.insert(i, val.clone());
        }
    }

    pub(crate) fn sign_applicator(&self, item: &Item) -> Option<SignApplicator<'_>> {
        let behavior = self.get_pumpkin_item(item.id)?.as_any();
        behavior
            .downcast_ref()
            .map(SignApplicator::Dye)
            .or_else(|| behavior.downcast_ref().map(SignApplicator::Glow))
            .or_else(|| behavior.downcast_ref().map(SignApplicator::Ink))
            .or_else(|| behavior.downcast_ref().map(SignApplicator::Wax))
    }

    // Sign applicators award ITEM_USED only after changing the sign.
    pub(crate) fn should_record_use_on(
        &self,
        item: &Item,
        target: impl FnOnce() -> &'static Block,
    ) -> bool {
        self.sign_applicator(item).is_none()
            || !pumpkin_data::tag::Block::MINECRAFT_ALL_SIGNS
                .built_in_ids()
                .contains(&target().id.as_u16())
    }

    pub fn on_use(&self, stack: &ItemStack, player: &Player, hand: Hand) {
        let (yaw, pitch) = player.rotation();
        self.on_use_with_rotation(stack, player, yaw, pitch, hand);
    }

    pub fn on_use_with_rotation(
        &self,
        stack: &ItemStack,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: Hand,
    ) {
        self.on_use_from(stack, player, (yaw, pitch), hand, None);
    }

    pub(crate) fn on_use_from(
        &self,
        stack: &ItemStack,
        player: &Player,
        (yaw, pitch): (f32, f32),
        hand: Hand,
        source: Option<&PlacementSource>,
    ) {
        let item = stack.item;
        let cooldown = stack.get_use_cooldown();
        let cooldown_group = cooldown
            .and_then(|c| c.cooldown_group.clone())
            .unwrap_or_else(|| item.registry_key.to_string());

        if player.is_on_cooldown(&cooldown_group) {
            return;
        }

        if let Some(pumpkin_item) = self.get_pumpkin_item(item.id) {
            let behaviour = pumpkin_item.as_any();
            let boat = behaviour.downcast_ref::<crate::item::items::boat::BoatItem>();
            let water = behaviour
                .downcast_ref::<crate::item::items::place_on_water::PlaceOnWaterBlockItem>();
            if boat.is_some() || water.is_some() {
                let mut captured = None;
                let source = source
                    .unwrap_or_else(|| captured.insert(PlacementSource::capture(player, hand)));
                if stack.is_empty() || !source.matches_stack(stack) || !source.is_current(player) {
                    source.sync(player);
                    return;
                }
                let placed = boat.map_or_else(
                    || water.is_some_and(|water| water.place(player, yaw, pitch, source)),
                    |boat| boat.place(player, yaw, pitch, source),
                );
                if !placed {
                    return;
                }
            } else {
                pumpkin_item.normal_use_with_hand(item, player, yaw, pitch, hand);
            }
        } else if stack
            .get_data_component::<pumpkin_data::data_component_impl::KineticWeaponImpl>()
            .is_some()
        {
            crate::item::items::spear::SpearItem
                .normal_use_with_hand(item, player, yaw, pitch, hand);
        } else if stack
            .get_data_component::<pumpkin_data::data_component_impl::InstrumentImpl>()
            .is_some()
        {
            crate::item::items::goat_horn::GoatHornItem
                .normal_use_with_hand(item, player, yaw, pitch, hand);
        } else if stack
            .get_data_component::<pumpkin_data::data_component_impl::RecipesImpl>()
            .is_some()
        {
            crate::item::items::knowledge_book::KnowledgeBookItem
                .normal_use_with_hand(item, player, yaw, pitch, hand);
        }

        if let Some(cooldown) = cooldown
            && self.get_use_duration(item.id).is_none()
            && stack.get_max_use_time() == 0
        {
            player.start_cooldown(cooldown_group, (cooldown.seconds * 20.0) as i32);
        }
    }

    pub fn on_stopped_using(&self, stack: &ItemStack, player: &Player) {
        if let Some(behaviour) = self.get_pumpkin_item(stack.item.id) {
            behaviour.on_stopped_using(stack, player);
        }
    }

    pub fn on_spear_jab(&self, stack: &ItemStack, player: &Player) {
        if let Some(behaviour) = self.get_pumpkin_item(stack.item.id) {
            behaviour.on_spear_jab(stack, player);
        } else if stack
            .get_data_component::<pumpkin_data::data_component_impl::PiercingWeaponImpl>()
            .is_some()
        {
            crate::item::items::spear::SpearItem.on_spear_jab(stack, player);
        }
    }

    pub fn on_use_tick(
        &self,
        stack: &ItemStack,
        user: &dyn crate::entity::EntityBase,
        remaining_use_ticks: i32,
    ) {
        if let Some(behaviour) = self.get_pumpkin_item(stack.item.id) {
            behaviour.on_use_tick(stack, user, remaining_use_ticks);
        } else if stack
            .get_data_component::<pumpkin_data::data_component_impl::KineticWeaponImpl>()
            .is_some()
        {
            crate::item::items::spear::SpearItem.on_use_tick(stack, user, remaining_use_ticks);
        }
    }

    /// Returns the item's use duration in ticks, as defined by its registered behaviour.
    /// Returns `None` if the item has no registered behaviour or its duration is 0.
    #[must_use]
    pub fn get_use_duration(&self, item_id: u16) -> Option<i32> {
        self.get_pumpkin_item(item_id)
            .map(|b| b.get_use_duration())
            .filter(|&d| d > 0)
    }

    #[expect(clippy::too_many_arguments)]
    pub fn use_on_block(
        &self,
        stack: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        cursor_pos: Vector3<f32>,
        block: &Block,
        server: &Server,
    ) -> BlockActionResult {
        self.use_on_block_with_hand(
            stack,
            player,
            location,
            face,
            cursor_pos,
            block,
            server,
            Hand::Right,
        )
    }

    #[expect(clippy::too_many_arguments)]
    pub(crate) fn use_on_block_with_hand(
        &self,
        stack: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        cursor_pos: Vector3<f32>,
        block: &Block,
        server: &Server,
        hand: Hand,
    ) -> BlockActionResult {
        let cooldown = stack.get_use_cooldown().cloned();
        let cooldown_group = cooldown
            .as_ref()
            .and_then(|c| c.cooldown_group.clone())
            .unwrap_or_else(|| stack.item.registry_key.to_string());

        if player.is_on_cooldown(&cooldown_group) {
            // Pass would allow the caller to place the block without using the item.
            return BlockActionResult::Fail;
        }

        let pumpkin_item = self.get_pumpkin_item(stack.item.id);
        let result = if let Some(pumpkin_item) = pumpkin_item {
            pumpkin_item.use_on_block_with_hand(
                stack, player, location, face, cursor_pos, block, server, hand,
            )
        } else if let Some(bt) = stack
            .get_data_component::<pumpkin_data::data_component_impl::BlockTransformerImpl>()
            .map(|b| b.transformer.clone())
        {
            match bt.strip_prefix("minecraft:").unwrap_or(&bt) {
                "axe" => crate::item::items::axe::AxeItem
                    .use_on_block(stack, player, location, face, cursor_pos, block, server),
                "hoe" => crate::item::items::hoe::HoeItem
                    .use_on_block(stack, player, location, face, cursor_pos, block, server),
                "shovel" => crate::item::items::shovel::ShovelItem
                    .use_on_block(stack, player, location, face, cursor_pos, block, server),
                _ => BlockActionResult::Pass,
            }
        } else {
            BlockActionResult::Pass
        };

        if matches!(
            result,
            BlockActionResult::Success | BlockActionResult::SuccessServer
        ) && let Some(cooldown) = cooldown
        {
            player.start_cooldown(cooldown_group, (cooldown.seconds * 20.0) as i32);
        }

        result
    }

    pub fn use_on_entity(
        &self,
        stack: &mut ItemStack,
        player: &Player,
        entity: &Arc<dyn EntityBase>,
    ) -> bool {
        let used = entity
            .get_mob()
            .is_some_and(|mob| equip_on_target(mob, player, stack))
            || self
                .get_pumpkin_item(stack.item.id)
                .is_some_and(|item| item.use_on_entity(stack, player, entity.clone()));
        if used && entity.get_living_entity().is_some() {
            player.world().game_event(
                Some(player),
                pumpkin_data::game_event::GameEvent::EntityInteract,
                entity.get_entity().pos.load(),
            );
        }
        used
    }

    pub fn can_mine(&self, item: &Item, player: &Player) -> bool {
        let pumpkin_block = self.get_pumpkin_item(item.id);
        if let Some(pumpkin_block) = pumpkin_block {
            return pumpkin_block.can_mine(player);
        }
        true
    }

    #[must_use]
    pub fn get_pumpkin_item(&self, item: u16) -> Option<&Arc<dyn ItemBehaviour>> {
        self.items.get(&item)
    }
}

#[cfg(test)]
mod tests {
    use super::should_try_block_placement;
    use crate::block::registry::BlockActionResult;

    #[test]
    fn block_placement_only_follows_pass() {
        assert!(should_try_block_placement(&BlockActionResult::Pass));

        for result in [
            BlockActionResult::Success,
            BlockActionResult::SuccessServer,
            BlockActionResult::Consume,
            BlockActionResult::Fail,
            BlockActionResult::PassToDefaultBlockAction,
        ] {
            assert!(!should_try_block_placement(&result));
        }
    }
}
