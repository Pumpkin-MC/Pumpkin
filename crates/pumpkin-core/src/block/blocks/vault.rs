use std::sync::Arc;

use pumpkin_data::BlockStateId;
use pumpkin_data::block_properties::{VaultLikeProperties, VaultState};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use crate::world::World;

use crate::block::entities::vault::VaultBlockEntity;
use crate::block::registry::BlockActionResult;
use crate::block::{BlockBehaviour, OnPlaceArgs, PlacedArgs, UseWithItemArgs};
use crate::entity::item::ItemEntity;
use crate::entity::{Entity, EntityBase};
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
        let mut props = VaultLikeProperties::from_state_id(state_id);
        if props.vault_state != VaultState::Active {
            return BlockActionResult::PassToDefaultBlockAction;
        }

        let Some(block_entity) = args.world.get_block_entity(args.position) else {
            return BlockActionResult::PassToDefaultBlockAction;
        };
        let Some(vault_entity) = block_entity.as_any().downcast_ref::<VaultBlockEntity>() else {
            return BlockActionResult::PassToDefaultBlockAction;
        };

        let item_id = args.item_stack.item.id;
        let is_valid_key = if props.ominous {
            item_id == Item::OMINOUS_TRIAL_KEY.id
        } else {
            item_id == Item::TRIAL_KEY.id
        };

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

        vault_entity.mark_rewarded(player_uuid);

        args.item_stack
            .decrement_unless_creative(args.player.gamemode.load(), 1);

        args.world.play_sound(
            Sound::BlockVaultInsertItem,
            SoundCategory::Blocks,
            &args.position.to_f64(),
        );
        args.world.play_sound(
            Sound::BlockVaultOpenShutter,
            SoundCategory::Blocks,
            &args.position.to_f64(),
        );

        props.vault_state = VaultState::Ejecting;
        args.world.set_block_state(
            args.position,
            props.to_state_id(args.block),
            BlockFlags::NOTIFY_ALL,
        );

        args.world.play_sound(
            Sound::BlockVaultEjectItem,
            SoundCategory::Blocks,
            &args.position.to_f64(),
        );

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

        for stack in loot_stacks {
            spawn_vault_loot(args.world, args.position, stack);
        }

        props.vault_state = VaultState::Active;
        args.world.set_block_state(
            args.position,
            props.to_state_id(args.block),
            BlockFlags::NOTIFY_ALL,
        );

        BlockActionResult::SuccessServer
    }
}

/// Spawns vault loot the vanilla way: centered on the block, ejected straight up.
///
/// Vanilla (`VaultState.ejectResultItem`) calls
/// `DropItemDispenseBehavior.spawnItem(level, item, 2, Direction.UP,
/// Vec3.atBottomCenterOf(pos).relative(Direction.UP, 1.2))`, which spawns the
/// item at the vault's top face with an upward velocity and no lateral
/// dispersion. `World::drop_stack` instead scatters items randomly within the
/// block, which is what made the loot fly off in random cardinal directions.
fn spawn_vault_loot(world: &Arc<World>, pos: &BlockPos, stack: ItemStack) {
    if stack.is_empty() {
        return;
    }
    let spawn_pos = Vector3::new(
        f64::from(pos.0.x) + 0.5,
        f64::from(pos.0.y) + 1.2,
        f64::from(pos.0.z) + 0.5,
    );
    let entity = Entity::new(Arc::clone(world), spawn_pos, &EntityType::ITEM);
    if !world.fire_item_spawn_event(&entity, &stack) {
        return;
    }
    // `DropItemDispenseBehavior` gives the item a small upward toss; `ItemEntity::new`
    // would add its own random spread, so use the explicit velocity constructor.
    let velocity = Vector3::new(0.0, 0.2, 0.0);
    let item_entity = Arc::new(ItemEntity::new_with_velocity(entity, stack, velocity, 10));
    world.spawn_entity(item_entity);
}
