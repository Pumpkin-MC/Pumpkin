use std::sync::Arc;

use pumpkin_data::BlockStateId;
use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_macros::pumpkin_block;
use pumpkin_world::world::BlockFlags;

use crate::block::entities::vault::VaultBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{BlockBehaviour, OnPlaceArgs, PlacedArgs, UseWithItemArgs};
use crate::entity::EntityBase;
use crate::world::loot::{LootContextParameters, generate_loot_from_handle};

#[pumpkin_block("minecraft:vault")]
pub struct VaultBlock;

impl BlockBehaviour for VaultBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = VaultLikeProperties::default(args.block);
        props.facing = args
            .player
            .living_entity
            .entity
            .get_horizontal_facing()
            .opposite();
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        let entity = VaultBlockEntity::new(*args.position);
        args.world.add_block_entity(Arc::new(entity));
    }

    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if args.item_stack.is_empty() {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        let state_id = args.world.get_block_state_id(args.position);
        let props = VaultLikeProperties::from_state_id(state_id);
        if props.vault_state != VaultState::Active {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let Some(block_entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(vault_entity) = block_entity.as_any().downcast_ref::<VaultBlockEntity>() else {
            return BlockActionResult::PassToDefaultBlockAction;
        };

        let key_item = configured_key_item(vault_entity, props.ominous);
        // Vanilla `canEjectReward` is false for an empty configured key.
        if key_item.is_empty() {
            return BlockActionResult::SuccessServer;
        }
        let is_valid_key = args.item_stack.are_items_and_components_equal(&key_item)
            && args.item_stack.item_count >= key_item.item_count;

        if !is_valid_key {
            args.world.play_sound(
                Sound::BlockVaultInsertItemFail,
                SoundCategory::Blocks,
                &args.position.to_f64(),
            );
            return BlockActionResult::SuccessServer;
        }

        let player_uuid = args.player.gameprofile.id;

        if vault_entity.has_rewarded(&player_uuid) {
            args.world.play_sound(
                Sound::BlockVaultRejectRewardedPlayer,
                SoundCategory::Blocks,
                &args.position.to_f64(),
            );
            return BlockActionResult::SuccessServer;
        }

        let custom_loot_table = vault_entity
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .and_then(|cfg| cfg.get_string("loot_table").map(str::to_owned));
        let default_loot_table = if props.ominous {
            "minecraft:chests/trial_chambers/reward_ominous"
        } else {
            "minecraft:chests/trial_chambers/reward"
        };
        let loot_table_key = custom_loot_table.as_deref().unwrap_or(default_loot_table);
        let loot_stacks = args
            .world
            .get_loot_table(loot_table_key)
            .map(|handle| {
                let params = LootContextParameters {
                    world: Some(args.world),
                    position: Some(args.position.to_centered_f64()),
                    this_entity: Some(args.player.as_ref() as &dyn EntityBase),
                    ..Default::default()
                };
                generate_loot_from_handle(&handle, rand::random(), &params)
            })
            .unwrap_or_default();
        if loot_stacks.is_empty() {
            return BlockActionResult::SuccessServer;
        }

        vault_entity.mark_rewarded(player_uuid);
        args.player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Used,
            args.item_stack.item.id as i32,
            1,
        );
        args.item_stack
            .decrement_unless_creative(args.player.gamemode.load(), key_item.item_count);

        let game_time = args
            .world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age;
        vault_entity.begin_unlocking(loot_stacks, game_time);

        let mut next_props = props;
        next_props.vault_state = VaultState::Unlocking;
        args.world.set_block_state(
            args.position,
            next_props.to_state_id(args.block),
            BlockFlags::NOTIFY_ALL,
        );
        args.world.play_sound(
            Sound::BlockVaultInsertItem,
            SoundCategory::Blocks,
            &args.position.to_f64(),
        );

        BlockActionResult::SuccessServer
    }
}

/// Vanilla `VaultConfig.keyItem`: the configured key, defaulting to the trial key variants
/// Pumpkin uses when a structure has no config.
fn configured_key_item(vault: &VaultBlockEntity, ominous: bool) -> ItemStack {
    vault
        .config
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .and_then(|config| config.get_compound("key_item"))
        .and_then(ItemStack::read_item_stack)
        .unwrap_or_else(|| {
            ItemStack::new(
                1,
                if ominous {
                    &Item::OMINOUS_TRIAL_KEY
                } else {
                    &Item::TRIAL_KEY
                },
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::position::BlockPos;

    #[test]
    fn configured_key_item_reads_count_and_item() {
        let vault = VaultBlockEntity::new(BlockPos::new(0, 0, 0));
        let mut key = NbtCompound::new();
        key.put_string("id", "minecraft:ominous_trial_key".to_string());
        key.put_int("count", 2);
        let mut config = NbtCompound::new();
        config.put_compound("key_item", key);
        *vault
            .config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(config);

        let item = configured_key_item(&vault, true);

        assert_eq!(item.item.id, Item::OMINOUS_TRIAL_KEY.id);
        assert_eq!(item.item_count, 2);
    }
}
