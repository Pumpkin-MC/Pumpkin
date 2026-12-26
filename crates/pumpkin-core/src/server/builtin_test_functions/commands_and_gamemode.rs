use std::time::Duration;

use pumpkin_data::{Block, block_properties::is_air, item::Item};
use pumpkin_gametest::{GameTestContext, GameTestError, GameTestResult};
use pumpkin_util::{
    GameMode, PermissionLvl,
    math::{position::BlockPos, vector3::Vector3},
};

use crate::{command::CommandSender, server::server_test_manager::server_world};

pub(super) async fn test_ban_ip_rejects_simulated_players(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    test.build_floor(3, 3, &Block::STONE).await?;
    let player = test
        .spawn_simulated_player(
            "BanIpTester",
            Vector3::new(1.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;
    player.set_permission_level(PermissionLvl::Three)?;

    let server = server_world(&test)?
        .server
        .upgrade()
        .ok_or_else(|| GameTestError::World("Server stopped".to_string()))?;
    let ban_count = || {
        server
            .data
            .banned_ip_list
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .banned_ips
            .len()
    };
    let before = ban_count();
    let result = player.run_command(&format!("ban-ip {}", player.name()));
    test.assert_true(
        matches!(result, Err(GameTestError::World(message)) if message.contains("no IP address")),
        "/ban-ip did not report that the simulated player has no IP address",
    )?;
    test.assert_true(ban_count() == before, "/ban-ip changed the ban list")?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_commands_gamemode_give_setblock(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 5, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let player = test
        .spawn_simulated_player(
            "CommandTester",
            Vector3::new(2.5, 1.0, 2.5),
            GameMode::Survival,
        )
        .await?;
    player.set_permission_level(PermissionLvl::Four)?;

    for command in ["gamemode creative", "give @s minecraft:diamond 5"] {
        player.run_command(command)?;
    }
    let marker = BlockPos::new(3, 2, 3);
    let world_marker = test.absolute_pos(&marker);
    player.run_command(&format!(
        "setblock {} {} {} minecraft:emerald_block",
        world_marker.0.x, world_marker.0.y, world_marker.0.z
    ))?;

    test.assert_true(
        player.gamemode() == GameMode::Creative,
        "Player /gamemode did not change the simulated player's mode",
    )?;
    let diamond_count = player.inventory_count(&Item::DIAMOND);
    test.assert_true(
        diamond_count == 5,
        "Player /give @s did not add five diamonds",
    )?;
    test.assert_true(
        test.block_state_id(&marker).await == Block::EMERALD_BLOCK.default_state.id,
        "Player /setblock did not place the emerald block",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_team_join_moves_membership(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    test.build_floor(3, 3, &Block::STONE).await?;
    let player = test
        .spawn_simulated_player(
            "TeamTester",
            Vector3::new(1.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;
    player.set_permission_level(PermissionLvl::Four)?;

    let red = format!("red_{}", player.name());
    let blue = format!("blue_{}", player.name());
    player.run_command(&format!("team add {red}"))?;
    player.run_command(&format!("team add {blue}"))?;
    player.run_command(&format!("team join {red} @s"))?;
    player.run_command(&format!("team join {blue} @s"))?;
    player.run_command(&format!("team join {blue} @s"))?;

    let world = server_world(&test)?;
    let (red_empty, blue_has_player_once) = {
        let scoreboard = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (
            scoreboard
                .get_team(&red)
                .is_some_and(|team| team.players.is_empty()),
            scoreboard.get_team(&blue).is_some_and(
                |team| matches!(team.players.as_slice(), [name] if name == player.name()),
            ),
        )
    };
    player.run_command(&format!("team remove {red}"))?;
    player.run_command(&format!("team remove {blue}"))?;

    test.assert_true(red_empty, "The previous team still has a member")?;
    test.assert_true(
        blue_has_player_once,
        "The destination should contain the player once",
    )?;
    test.succeed();
    Ok(())
}

#[expect(
    clippy::too_many_lines,
    reason = "the criteria share the same two-player command fixture"
)]
pub(super) async fn test_scoreboard_automatic_criteria(
    test: GameTestContext,
) -> GameTestResult<()> {
    use std::sync::atomic::Ordering;

    use pumpkin_protocol::java::client::play::RenderType;

    test.set_dimensions(5, 3, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    let source = test
        .spawn_simulated_player(
            "CriteriaSource",
            Vector3::new(1.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;
    let target = test
        .spawn_simulated_player(
            "CriteriaTarget",
            Vector3::new(3.5, 1.0, 3.5),
            GameMode::Survival,
        )
        .await?;
    source.set_permission_level(PermissionLvl::Four)?;

    let world = server_world(&test)?;
    let player = world
        .get_player_by_id(source.entity_id())
        .ok_or_else(|| GameTestError::World("Simulated player is missing".to_string()))?;
    let prefix = source.name().to_string();
    let name = |criterion: &str| format!("{prefix}_{criterion}");
    let objectives = [
        ("hp", "health"),
        ("food", "food"),
        ("air", "air"),
        ("armor", "armor"),
        ("xp", "xp"),
        ("level", "level"),
        ("jumps", "minecraft.custom:minecraft.jump"),
        ("deaths", "deathCount"),
        ("kills", "totalKillCount"),
        ("players", "playerKillCount"),
        ("teamkill", "teamkill.blue"),
        ("killedbyteam", "killedByTeam.red"),
        ("killedplayer", "minecraft.killed:minecraft.player"),
        ("since_death", "minecraft.custom:minecraft.time_since_death"),
    ];
    for (short, criterion) in objectives {
        source.run_command(&format!(
            "scoreboard objectives add {} {criterion}",
            name(short)
        ))?;
    }
    for criterion in [
        "unknown",
        "teamkill.chartreuse",
        "minecraft.mined:minecraft.missing",
    ] {
        test.assert_true(
            source
                .run_command(&format!(
                    "scoreboard objectives add {} {criterion}",
                    name("invalid")
                ))
                .is_err(),
            format!("The command accepted invalid criterion {criterion}"),
        )?;
    }
    {
        let board = world
            .scoreboard
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        test.assert_true(
            board
                .get_objective(&name("hp"))
                .is_some_and(|objective| objective.render_type == RenderType::Hearts),
            "Health did not default to hearts",
        )
    }?;
    test.assert_true(
        source
            .run_command(&format!("scoreboard players set @s {} 30", name("hp")))
            .is_err(),
        "The health criterion allowed a command to write its score",
    )?;

    let red_team = name("red");
    let blue_team = name("blue");
    for command in [
        format!("team add {red_team}"),
        format!("team add {blue_team}"),
        format!("team modify {red_team} color red"),
        format!("team modify {blue_team} color blue"),
        format!("team join {red_team} @s"),
        format!("team join {blue_team} {}", target.name()),
        format!("scoreboard players set @s {} 5", name("jumps")),
        format!(
            "scoreboard players set {} {} 9",
            target.name(),
            name("since_death")
        ),
        "damage @s 5.5 minecraft:generic".to_string(),
        "effect give @s minecraft:absorption 30 0 true".to_string(),
        "attribute @s minecraft:armor base set 5".to_string(),
        "experience add @s 7 points".to_string(),
        "experience set @s 4 levels".to_string(),
    ] {
        source.run_command(&command)?;
    }
    player.hunger_manager.level.store(12);
    player.breath_manager.air_supply.store(1, Ordering::Relaxed);
    player.jump();

    let live_prefix = prefix.clone();
    let holder = source.name().to_string();
    test.start_sequence()
        .then_wait_until(move |test| {
            let holder = holder.clone();
            let prefix = live_prefix.clone();
            async move {
                let world = server_world(&test)?;
                let board = world
                    .scoreboard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for (name, expected) in [
                    ("hp", 19),
                    ("food", 12),
                    ("armor", 5),
                    ("xp", 7),
                    ("level", 4),
                    ("jumps", 6),
                ] {
                    let score = board.get_score_value(&holder, &format!("{prefix}_{name}"));
                    test.assert_true(
                        score == Some(expected),
                        format!("{name} was {score:?}, expected {expected}"),
                    )?;
                }
                test.assert_true(
                    board
                        .get_score_value(&holder, &format!("{prefix}_air"))
                        .is_some_and(|air| air < 300),
                    "Air score did not follow the player's breath",
                )
            }
        })
        .then_execute(move |test| {
            let source = source.clone();
            let target = target.clone();
            let prefix = prefix.clone();
            let red_team = red_team.clone();
            let blue_team = blue_team.clone();
            async move {
                source.run_command(&format!(
                    "damage {} 100 minecraft:player_attack by @s",
                    target.name()
                ))?;
                {
                    let world = server_world(&test)?;
                    let board = world
                        .scoreboard
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (holder, name, expected) in [
                        (source.name(), "kills", 1),
                        (source.name(), "players", 1),
                        (source.name(), "teamkill", 1),
                        (source.name(), "killedplayer", 1),
                        (target.name(), "killedbyteam", 1),
                        (target.name(), "deaths", 1),
                        (target.name(), "since_death", 0),
                    ] {
                        let score = board.get_score_value(holder, &format!("{prefix}_{name}"));
                        test.assert_true(
                            score == Some(expected),
                            format!("{name} was {score:?}, expected {expected}"),
                        )?;
                    }
                }
                for (name, _) in objectives {
                    source.run_command(&format!("scoreboard objectives remove {prefix}_{name}"))?;
                }
                source.run_command(&format!("team remove {red_team}"))?;
                source.run_command(&format!("team remove {blue_team}"))?;
                Ok(())
            }
        })
        .then_succeed();
    Ok(())
}

pub(super) async fn test_spreadplayers_lands_under_height_limit(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(5, 4, 5).await?;
    test.build_floor(5, 5, &Block::STONE).await?;
    // The roof is above the limit. The floor below it has two blocks of clearance.
    for x in 2..=4 {
        for z in 2..=4 {
            test.set_block_default(&BlockPos::new(x, 3, z), &Block::STONE)
                .await?;
        }
    }
    let player = test
        .spawn_simulated_player(
            "SpreadTester",
            Vector3::new(1.5, 1.0, 1.5),
            GameMode::Creative,
        )
        .await?;
    player.set_permission_level(PermissionLvl::Four)?;
    let start = BlockPos::floored_v(player.position());
    let landing = test.absolute_pos(&BlockPos::new(3, 1, 3));
    let world = server_world(&test)?;
    let floor_limit = player.run_command(&format!(
        "spreadplayers {} {} 0 1 under {} false @s",
        landing.0.x, landing.0.z, world.min_y
    ));
    test.assert_true(
        matches!(floor_limit, Err(GameTestError::World(message)) if message.contains("Could not spread")),
        "Spreading at the world-floor limit did not immediately report a spread failure",
    )?;

    player.run_command(&format!(
        "spreadplayers {} {} 0 1 under {} false @s",
        landing.0.x, landing.0.z, landing.0.y
    ))?;

    // The headless GameTest server can exhaust its tick budget while chunk generation runs.
    let feet = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let feet = BlockPos::floored_v(player.position());
            if feet != start {
                break feet;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| GameTestError::World("Spread did not teleport the player within 30s".into()))?;

    test.assert_true(
        feet.0.x.abs_diff(landing.0.x) <= 1 && feet.0.z.abs_diff(landing.0.z) <= 1,
        format!("The player landed outside the spread area at {feet:?}"),
    )?;
    test.assert_true(
        feet.0.y == landing.0.y,
        format!("The player landed at {feet:?}; expected Y={}", landing.0.y),
    )?;

    let ground = BlockPos::new(feet.0.x, feet.0.y - 1, feet.0.z);
    test.assert_true(
        world.get_block_state_id_async(&ground).await == Block::STONE.default_state.id,
        format!("The player landed without ground below their feet at {feet:?}"),
    )?;
    test.assert_true(
        is_air(world.get_block_state_id_async(&feet).await)
            && is_air(world.get_block_state_id_async(&feet.up()).await),
        format!("The player landed without clearance at {feet:?}"),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_spreadplayers_respects_teams(test: GameTestContext) -> GameTestResult<()> {
    test.set_dimensions(9, 4, 9).await?;
    test.build_floor(9, 9, &Block::STONE).await?;
    // The corners are outside the spread area, so every target has to move.
    let mut players = Vec::new();
    for (name, x, z) in [
        ("SpreadRedA", 0.5, 0.5),
        ("SpreadRedB", 8.5, 0.5),
        ("SpreadBlue", 0.5, 8.5),
    ] {
        players.push(
            test.spawn_simulated_player(name, Vector3::new(x, 1.0, z), GameMode::Creative)
                .await?,
        );
    }
    let [red_a, red_b, blue] = players.as_slice() else {
        return Err(GameTestError::World("Expected three players".into()));
    };
    red_a.set_permission_level(PermissionLvl::Four)?;

    let tag = format!("spread_{}", red_a.name());
    let red = format!("red_{}", red_a.name());
    let blue_team = format!("blue_{}", red_a.name());
    for command in [
        format!("team add {red}"),
        format!("team add {blue_team}"),
        format!("team join {red} {}", red_a.name()),
        format!("team join {red} {}", red_b.name()),
        format!("team join {blue_team} {}", blue.name()),
    ] {
        red_a.run_command(&command)?;
    }
    for player in &players {
        red_a.run_command(&format!("tag {} add {tag}", player.name()))?;
    }
    let starts: Vec<_> = players
        .iter()
        .map(|player| BlockPos::floored_v(player.position()))
        .collect();

    let center = test.absolute_pos(&BlockPos::new(4, 1, 4));
    let spread = red_a.run_command(&format!(
        "spreadplayers {} {} 2 3 under {} true @a[tag={tag}]",
        center.0.x, center.0.z, center.0.y
    ));
    red_a.run_command(&format!("team remove {red}"))?;
    red_a.run_command(&format!("team remove {blue_team}"))?;
    spread?;

    let feet = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let feet: Vec<_> = players
                .iter()
                .map(|player| BlockPos::floored_v(player.position()))
                .collect();
            if feet.iter().zip(&starts).all(|(feet, start)| feet != start) {
                break feet;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| GameTestError::World("Spread did not teleport every player within 30s".into()))?;

    test.assert_true(
        feet[0] == feet[1],
        format!("Teammates landed apart at {:?} and {:?}", feet[0], feet[1]),
    )?;
    // Piles at least 2 apart can't share a block.
    test.assert_true(
        feet[2] != feet[0],
        format!("Both teams landed at {:?}", feet[0]),
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_list_counts_visible_simulated_players(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    test.build_floor(3, 3, &Block::STONE).await?;
    let player = test
        .spawn_simulated_player(
            "ListTester",
            Vector3::new(1.5, 1.0, 1.5),
            GameMode::Survival,
        )
        .await?;
    let server = server_world(&test)?
        .server
        .upgrade()
        .ok_or_else(|| GameTestError::World("Server stopped".to_string()))?;
    let source = CommandSender::Dummy.into_source(&server);
    let dispatcher = server.command_dispatcher.load();
    let list_count = || {
        dispatcher
            .execute_input("list", &source)
            .map_err(|error| GameTestError::World(error.message.get_text()))
    };

    player.set_visible_in_list(false);
    let hidden_count = list_count()?;
    player.set_visible_in_list(true);
    let visible_count = list_count();
    player.set_visible_in_list(false);
    test.assert_true(
        visible_count? == hidden_count + 1,
        "/list did not count a simulated player marked visible",
    )?;
    test.succeed();
    Ok(())
}

pub(super) async fn test_experience_add_negative_levels(
    test: GameTestContext,
) -> GameTestResult<()> {
    test.set_dimensions(3, 3, 3).await?;
    test.build_floor(3, 3, &Block::STONE).await?;
    let player = test
        .spawn_simulated_player("XpTester", Vector3::new(1.5, 1.0, 1.5), GameMode::Survival)
        .await?;
    player.set_permission_level(PermissionLvl::Two)?;
    let level = || player.experience_level();
    let progress = || player.experience_progress();
    let points = || player.experience_points();

    player.run_command("xp set @s 24 levels")?;
    test.assert_true(level() == 24, "/xp set did not give 24 levels")?;

    player.run_command("xp add @s 10 points")?;
    test.assert_true(
        level() == 24 && progress() > 0.0 && points() > 0,
        format!(
            "/xp add points setup left the player at {} levels, {} progress and {} points",
            level(),
            progress(),
            points()
        ),
    )?;

    player.run_command("xp add @s -100 levels")?;
    test.assert_true(
        level() == 0,
        format!("/xp add left the player at {} levels", level()),
    )?;
    test.assert_true(
        progress() == 0.0 && points() == 0,
        format!(
            "/xp add left the player at {} progress and {} points",
            progress(),
            points()
        ),
    )?;
    test.succeed();
    Ok(())
}
