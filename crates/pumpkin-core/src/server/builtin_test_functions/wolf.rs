use pumpkin_data::{
    Block, damage::DamageType, data_component_impl::EquipmentSlot, item::Item,
    item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{GameMode, Hand, math::vector3::Vector3};

use crate::server::server_test_manager::server_world;

pub(super) async fn test_wolf_armor(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(7, 5, 7).await?;
    test.build_floor(7, 7, &Block::STONE).await?;
    let owner = test
        .spawn_simulated_player("WolfOwner", Vector3::new(2.5, 1.0, 3.5), GameMode::Survival)
        .await?;
    let wolf = test
        .spawn_entity("minecraft:wolf", Vector3::new(4.5, 1.0, 3.5))
        .await?;
    wolf.set_no_ai(true)?;
    let world = server_world(&test)?;
    let entity = world
        .get_entity_by_id(wolf.entity_id())
        .ok_or_else(|| GameTestError::World("Missing wolf".into()))?;
    let tamable = entity
        .get_mob()
        .and_then(|mob| mob.as_tamable())
        .ok_or_else(|| GameTestError::World("Wolf cannot be tamed".into()))?;
    let player = world
        .get_player_by_id(owner.entity_id())
        .ok_or_else(|| GameTestError::World("Missing owner".into()))?;
    tamable.tame(player.gameprofile.id);
    let living = &tamable.get_mob_entity().living_entity;
    let armor = || {
        living
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&EquipmentSlot::BODY)
    };

    owner.set_held_item(Hand::Left, ItemStack::new(1, &Item::WOLF_ARMOR))?;
    owner.interact_with(&wolf, Hand::Left)?;
    test.assert_true(
        owner.held_item(Hand::Left).is_empty() && armor().item == &Item::WOLF_ARMOR,
        "The owner could not equip wolf armor from the offhand",
    )?;

    entity.damage(entity.as_ref(), 16.5, DamageType::GENERIC);
    test.assert_true(
        armor().get_damage() == 17 && living.health.load() == 40.0,
        "Armor did not absorb the full hit and round durability loss up",
    )?;
    tamable.set_in_sitting_pose(true);
    owner.set_held_item(Hand::Right, ItemStack::new(1, &Item::ARMADILLO_SCUTE))?;
    owner.interact_with(&wolf, Hand::Right)?;
    test.assert_true(
        armor().get_damage() == 9 && owner.held_item(Hand::Right).is_empty(),
        "One scute should restore eight durability",
    )?;
    owner.set_gamemode(GameMode::Creative)?;
    owner.set_held_item(Hand::Right, ItemStack::new(1, &Item::ARMADILLO_SCUTE))?;
    owner.interact_with(&wolf, Hand::Right)?;
    test.assert_true(
        armor().get_damage() == 1 && owner.held_item(Hand::Right).item_count == 1,
        "Creative repair consumed a scute or restored the wrong durability",
    )?;
    owner.set_gamemode(GameMode::Survival)?;
    owner.set_held_item(Hand::Right, ItemStack::new(1, &Item::SHEARS))?;
    owner.interact_with(&wolf, Hand::Right)?;
    test.assert_true(
        armor().is_empty() && owner.held_item(Hand::Right).get_damage() == 1,
        "Shearing did not remove the armor and damage the shears",
    )?;
    test.succeed();
    Ok(())
}
