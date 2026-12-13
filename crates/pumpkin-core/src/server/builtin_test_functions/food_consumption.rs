use std::{
    future::ready,
    sync::{Arc, Mutex},
};

use pumpkin_data::{
    Block,
    data_component_impl::{ConsumableImpl, FoodImpl},
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestResult, GameTestSequence};
use pumpkin_util::{
    Difficulty, GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::{
    entity::{EntityBase, player::Player},
    net::java::JavaClient,
    server::server_test_manager::server_world,
};

const ATTEMPTS: u8 = 10;

pub(super) async fn test_repeated_food_consumption(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let simulated = test
        .spawn_simulated_player(
            "FoodTester",
            Vector3::new(2.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(simulated.entity_id())
        .ok_or_else(|| test.fail("Simulated player is missing"))?;
    test.assert_true(
        world.level_info.load().difficulty == Difficulty::Hard,
        "Expected the test environment to set Hard difficulty",
    )?;
    let position = simulated.position();
    let failures = Arc::new(Mutex::new(Vec::new()));
    let mut sequence = test.start_sequence();

    for item in (0..=u16::MAX).map_while(Item::from_id) {
        sequence = schedule_held_food_attempts(sequence, &player, item, position, &failures);
    }

    let cake = BlockPos::new(2, 1, 3);
    for attempt in 1..=ATTEMPTS {
        let player = player.clone();
        let simulated = simulated.clone();
        let failures = failures.clone();
        sequence = sequence
            .then_execute(move |test| {
                let player = player.clone();
                let simulated = simulated.clone();
                let failures = failures.clone();
                async move {
                    if attempt == 1
                        || test.block_state_id(&cake).await == Block::AIR.default_state.id
                    {
                        test.set_block_default(&cake, &Block::CAKE).await?;
                    }
                    player.hunger_manager.set_level(0);
                    let result = simulated.use_block(&test.absolute_pos(&cake), Hand::Right);
                    if result.is_err() || player.hunger_manager.level.load() != 2 {
                        failures
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push(format!("cake #{attempt}"));
                    }
                    player.hunger_manager.set_level(0);
                    player.hunger_manager.set_saturation(0.0);
                    Ok(())
                }
            })
            .then_idle(1);
    }

    sequence
        .then_execute(move |test| {
            let failures = failures
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            ready(test.assert_true(
                failures.is_empty(),
                format!("Failed food attempts: {}", failures.join(", ")),
            ))
        })
        .then_succeed();
    Ok(())
}

fn schedule_held_food_attempts(
    mut sequence: GameTestSequence,
    player: &Arc<Player>,
    item: &'static Item,
    position: Vector3<f64>,
    failures: &Arc<Mutex<Vec<String>>>,
) -> GameTestSequence {
    let template = ItemStack::new(1, item);
    let (Some(food), Some(consumable)) = (
        template.get_data_component::<FoodImpl>(),
        template.get_data_component::<ConsumableImpl>(),
    ) else {
        return sequence;
    };
    let nutrition = food.nutrition as u8;
    let duration = consumable.consume_ticks() as u32;
    let halfway = duration / 2;
    let cooldown = template
        .get_use_cooldown()
        .map_or(0, |component| (component.seconds * 20.0) as u32);
    let batch = template.get_max_stack_size().min(ATTEMPTS);

    for attempt in 0..ATTEMPTS {
        let before = batch - attempt % batch;
        let try_other_hand = item == &Item::APPLE && attempt == 1;
        let start = player.clone();
        let replay = player.clone();
        let check = player.clone();
        let failures = failures.clone();
        sequence = sequence
            .then_execute(move |_| {
                start.get_entity().set_pos(position);
                if start.living_entity.health.load() < 4.0 {
                    start.living_entity.set_health(20.0);
                }
                start.hunger_manager.set_level(0);
                start.hunger_manager.set_saturation(0.0);
                start.hunger_manager.set_exhaustion(0.0);
                if attempt % batch == 0 {
                    start.inventory().set_held_item(ItemStack::new(batch, item));
                }
                if try_other_hand {
                    start
                        .inventory()
                        .set_stack_in_hand(Hand::Left, ItemStack::new(1, &Item::CARROT));
                }
                let mut stack = start.inventory().held_item();
                JavaClient::prepare_hand_item_for_use(&start, Hand::Right, &mut stack);
                ready(Ok(()))
            })
            .then_execute_after(halfway, move |_| {
                if attempt > 0 {
                    let mut stack = replay.inventory().held_item();
                    JavaClient::prepare_hand_item_for_use(&replay, Hand::Right, &mut stack);
                }
                if try_other_hand {
                    let mut stack = replay.inventory().off_hand_item();
                    JavaClient::prepare_hand_item_for_use(&replay, Hand::Left, &mut stack);
                }
                ready(Ok(()))
            })
            .then_execute_after(duration - halfway, move |_| {
                let stack = check.inventory().held_item();
                let remaining = if stack.item == item {
                    stack.item_count
                } else {
                    0
                };
                let hunger = check.hunger_manager.level.load();
                if try_other_hand {
                    check
                        .inventory()
                        .set_stack_in_hand(Hand::Left, ItemStack::EMPTY.clone());
                }
                if hunger != nutrition || remaining != before - 1 {
                    failures
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push(format!(
                            "{} #{} (food {hunger}, items {remaining})",
                            item.registry_key,
                            attempt + 1,
                        ));
                    check.living_entity.clear_active_hand();
                    check
                        .inventory()
                        .set_held_item(ItemStack::new(before - 1, item));
                }
                check.hunger_manager.set_level(0);
                check.hunger_manager.set_saturation(0.0);
                ready(Ok(()))
            })
            .then_idle(cooldown);
    }
    sequence
}
