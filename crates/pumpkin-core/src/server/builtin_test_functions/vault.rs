use pumpkin_data::{
    Block,
    block_properties::{VaultLikeProperties, VaultState},
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_gametest::{GameTestContext, GameTestResult};
use pumpkin_nbt::NbtCompound;
use pumpkin_util::{
    GameMode, Hand,
    math::{position::BlockPos, vector3::Vector3},
};

const VAULT: BlockPos = BlockPos::new(5, 1, 5);

async fn assert_state(test: &GameTestContext, expected: VaultState) -> GameTestResult<()> {
    test.assert_block_present(&VAULT, &Block::VAULT).await?;
    let actual = VaultLikeProperties::from_state_id(test.block_state_id(&VAULT).await).vault_state;
    test.assert_true(
        actual == expected,
        format!("Expected {expected:?} vault, found {actual:?}"),
    )
}

pub(super) async fn test_vault_player_detection(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(11, 4, 11).await?;
    test.build_floor(11, 11, &Block::STONE).await?;
    test.set_block_default(&VAULT, &Block::VAULT).await?;
    for y in 1..=2 {
        test.set_block_default(&BlockPos::new(7, y, 6), &Block::STONE)
            .await?;
    }
    test.spawn_simulated_player(
        "VaultSpectator",
        Vector3::new(4.5, 1.0, 5.5),
        GameMode::Spectator,
    )
    .await?;
    let boundary = Vector3::new(9.5, 1.0, 5.5);
    let player = test
        .spawn_simulated_player("VaultVisitor", boundary, GameMode::Creative)
        .await?;
    let move_to = |position| {
        let player = player.clone();
        let destination = test.absolute_vec(position);
        move |_: GameTestContext| {
            let result = player.teleport_to(destination);
            async move { result }
        }
    };
    test.start_sequence()
        .then_execute_after(21, |test| async move {
            assert_state(&test, VaultState::Inactive).await
        })
        // The player's block is inside the radius even though their feet are outside.
        .then_execute(move_to(Vector3::new(8.9, 1.0, 7.9)))
        .then_wait_until(|test| async move { assert_state(&test, VaultState::Active).await })
        .then_execute(move_to(boundary))
        .then_execute_after(20, |test| async move {
            assert_state(&test, VaultState::Active).await
        })
        .then_execute(move_to(Vector3::new(10.5, 1.0, 5.5)))
        .then_wait_until_after(20, |test| async move {
            assert_state(&test, VaultState::Inactive).await
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_vault_unlock_and_eject(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(11, 5, 11).await?;
    test.build_floor(11, 11, &Block::STONE).await?;
    let mut key = NbtCompound::new();
    key.put_string("id", "minecraft:ominous_trial_key".into());
    key.put_int("count", 2);
    let mut config = NbtCompound::new();
    config.put_compound("key_item", key);
    // Two guaranteed rolls, flower pot then poppy. The vault ejects in reverse.
    config.put_string("loot_table", "minecraft:blocks/potted_poppy".into());
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:vault".into());
    nbt.put_compound("config", config);
    test.set_block_with_nbt(&VAULT, Block::VAULT.default_state.id, &nbt)
        .await?;
    let player = test
        .spawn_simulated_player(
            "VaultOpener",
            Vector3::new(5.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;

    test.start_sequence()
        .then_wait_until(|test| async move { assert_state(&test, VaultState::Active).await })
        .then_execute(move |test| {
            let player = player.clone();
            async move {
                let position = test.absolute_pos(&VAULT);
                player.set_held_item(Hand::Right, ItemStack::new(1, &Item::OMINOUS_TRIAL_KEY))?;
                player.use_block(&position, Hand::Right)?;
                test.assert_true(
                    player.held_item(Hand::Right).item_count == 1,
                    "The vault consumed an insufficient key stack",
                )?;
                player.set_held_item(Hand::Right, ItemStack::new(3, &Item::OMINOUS_TRIAL_KEY))?;
                player.use_block(&position, Hand::Right)?;
                test.assert_true(
                    player.held_item(Hand::Right).item_count == 1,
                    "The vault did not consume the configured key count",
                )?;
                assert_state(&test, VaultState::Unlocking).await
            }
        })
        .then_wait_until_after(14, |test| async move {
            assert_state(&test, VaultState::Ejecting).await
        })
        .then_wait_until_after(20, |test| async move {
            test.assert_item_entity_present("minecraft:poppy", &VAULT, 1.0)
                .await
        })
        .then_wait_until_after(20, |test| async move {
            test.assert_item_entity_present("minecraft:flower_pot", &VAULT, 1.0)
                .await
        })
        .then_wait_until_after(20, |test| async move {
            assert_state(&test, VaultState::Inactive).await
        })
        .then_succeed();
    Ok(())
}
