use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use pumpkin_data::{
    Advancement, Block, damage::DamageType, data_component_impl::EquipmentSlot,
    enchantment::Enchantment, item::Item, item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{GameMode, Hand, math::vector3::Vector3};

use super::TestEventHandlers;
use crate::{
    entity::player::advancement::AdvancementProgress,
    plugin::{
        BoxFuture, EventRwHandler,
        api::events::player::{
            player_advancement_done::PlayerAdvancementDoneEvent,
            player_shear_entity::PlayerShearEntityEvent,
        },
    },
    server::{Server, server_test_manager::server_world},
};

struct WolfShearingEvents {
    player_id: i32,
    cancel: AtomicBool,
    advancements: AtomicUsize,
}

impl EventRwHandler<PlayerShearEntityEvent> for WolfShearingEvents {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerShearEntityEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id {
                event.cancelled = self.cancel.load(Ordering::Relaxed);
            }
        })
    }
}

impl EventRwHandler<PlayerAdvancementDoneEvent> for WolfShearingEvents {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerAdvancementDoneEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.entity_id() == self.player_id
                && event.advancement_id == "minecraft:husbandry/remove_wolf_armor"
            {
                self.advancements.fetch_add(1, Ordering::Relaxed);
            }
        })
    }
}

#[expect(
    clippy::too_many_lines,
    reason = "Exercises equipment, repair, and shearing in one wolf armor lifecycle"
)]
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

    let server = world
        .server
        .upgrade()
        .ok_or_else(|| GameTestError::World("Server stopped".into()))?;
    let hooks = Arc::new(WolfShearingEvents {
        player_id: owner.entity_id(),
        cancel: AtomicBool::new(false),
        advancements: AtomicUsize::new(0),
    });
    let handlers = TestEventHandlers::new(&server.plugin_manager, owner.entity_id());
    handlers.register::<PlayerShearEntityEvent>(hooks.clone());
    handlers.register::<PlayerAdvancementDoneEvent>(hooks.clone());
    let advancement_done = || {
        player
            .advancements
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .progress
            .map
            .get(&Advancement::HUSBANDRY_REMOVE_WOLF_ARMOR.id)
            .is_some_and(AdvancementProgress::is_done)
    };
    owner.set_held_item(Hand::Right, ItemStack::new(1, &Item::SHEARS))?;
    owner.interact_with(&wolf, Hand::Right)?;
    test.assert_true(
        !advancement_done() && hooks.advancements.load(Ordering::Relaxed) == 0,
        "Shearing an unarmored wolf granted the advancement",
    )?;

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
    let assert_not_sheared = |message| {
        test.assert_true(
            !armor().is_empty()
                && owner.held_item(Hand::Right).get_damage() == 0
                && !advancement_done()
                && hooks.advancements.load(Ordering::Relaxed) == 0,
            message,
        )
    };
    player.living_entity.entity.set_sneaking(true);
    owner.interact_with(&wolf, Hand::Right)?;
    assert_not_sheared("Sneaking removed armor or granted the advancement")?;
    player.living_entity.entity.set_sneaking(false);

    tamable.tame(uuid::Uuid::nil());
    owner.interact_with(&wolf, Hand::Right)?;
    assert_not_sheared("A non-owner removed armor or earned the advancement")?;
    tamable.tame(player.gameprofile.id);

    let original_armor = armor();
    let mut cursed_armor = original_armor.clone();
    cursed_armor.add_enchantment(&Enchantment::BINDING_CURSE, 1);
    tamable
        .get_mob_entity()
        .set_item_slot(&EquipmentSlot::BODY, cursed_armor);
    owner.interact_with(&wolf, Hand::Right)?;
    assert_not_sheared("Binding curse did not prevent armor removal and the advancement")?;
    tamable
        .get_mob_entity()
        .set_item_slot(&EquipmentSlot::BODY, original_armor);

    hooks.cancel.store(true, Ordering::Relaxed);
    owner.interact_with(&wolf, Hand::Right)?;
    assert_not_sheared("Cancelled shearing removed armor or granted the advancement")?;
    hooks.cancel.store(false, Ordering::Relaxed);

    owner.interact_with(&wolf, Hand::Right)?;
    test.assert_true(
        armor().is_empty()
            && owner.held_item(Hand::Right).get_damage() == 1
            && advancement_done()
            && hooks.advancements.load(Ordering::Relaxed) == 1,
        "Successful shearing did not remove armor and grant the advancement once",
    )?;
    owner.interact_with(&wolf, Hand::Right)?;
    test.assert_true(
        hooks.advancements.load(Ordering::Relaxed) == 1
            && owner.held_item(Hand::Right).get_damage() == 1,
        "Shearing the now-unarmored wolf repeated the advancement or damaged the shears",
    )?;
    test.succeed();
    Ok(())
}
