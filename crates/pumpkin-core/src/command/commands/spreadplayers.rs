use crate::plugin::api::events::player::player_teleport::TeleportCause;
use pumpkin_data::block_properties::is_air;
use pumpkin_data::tag::{self, Taggable};
use pumpkin_data::{Block, BlockState, BlockStateId, translation};
use pumpkin_util::PermissionLvl;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;

use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::coordinates::vec2::Vec2ArgumentType;
use crate::command::argument_types::core::bool::BoolArgumentType;
use crate::command::argument_types::core::float::FloatArgumentType;
use crate::command::argument_types::core::integer::IntegerArgumentType;
use crate::command::argument_types::entity::EntityArgumentType;
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::world::World;
use std::sync::Arc;

const DESCRIPTION: &str = "Teleports entities to random surface locations within an area.";

const PERMISSION: &str = "minecraft:command.spreadplayers";

const ARG_CENTER: &str = "center";
const ARG_SPREAD_DISTANCE: &str = "spreadDistance";
const ARG_MAX_RANGE: &str = "maxRange";
const ARG_MAX_HEIGHT: &str = "maxHeight";
const ARG_RESPECT_TEAMS: &str = "respectTeams";
const ARG_TARGETS: &str = "targets";

/// The maximum number of relaxation/retry iterations, matching Vanilla.
const MAX_ITERATIONS: usize = 10000;

const FAILED_ENTITIES_ERROR_TYPE: CommandErrorType<4> = CommandErrorType::new(
    translation::java::COMMANDS_SPREADPLAYERS_FAILED_ENTITIES,
    translation::bedrock::COMMANDS_SPREADPLAYERS_FAILURE_PLAYERS,
);

const FAILED_TEAMS_ERROR_TYPE: CommandErrorType<4> = CommandErrorType::new(
    translation::java::COMMANDS_SPREADPLAYERS_FAILED_TEAMS,
    translation::bedrock::COMMANDS_SPREADPLAYERS_FAILURE_TEAMS,
);

const INVALID_MAX_HEIGHT_ERROR_TYPE: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_SPREADPLAYERS_FAILED_INVALID_HEIGHT,
    translation::java::COMMANDS_SPREADPLAYERS_FAILED_INVALID_HEIGHT,
);

/// A candidate spread location, equivalent to Vanilla's
/// `SpreadPlayersCommand.Position`.
#[derive(Clone, Copy, Default)]
struct Pile {
    x: f64,
    z: f64,
}

impl Pile {
    fn distance(&self, other: &Self) -> f64 {
        let dx = self.x - other.x;
        let dz = self.z - other.z;
        dx.hypot(dz)
    }

    fn randomize(&mut self, area: &SpreadArea) {
        self.x = rand::random_range(area.min_x..=area.max_x);
        self.z = rand::random_range(area.min_z..=area.max_z);
    }

    /// Clamps this pile into the spread area. Returns whether it moved.
    fn clamp(&mut self, area: &SpreadArea) -> bool {
        let mut moved = false;
        if self.x < area.min_x {
            self.x = area.min_x;
            moved = true;
        } else if self.x > area.max_x {
            self.x = area.max_x;
            moved = true;
        }
        if self.z < area.min_z {
            self.z = area.min_z;
            moved = true;
        } else if self.z > area.max_z {
            self.z = area.max_z;
            moved = true;
        }
        moved
    }

    /// Reads this pile's column, loading or generating its chunk the way vanilla's
    /// block reads do. Returns the spawn y and the block state below it.
    async fn read_column(&self, world: &World, max_height: i32) -> (i32, Option<BlockStateId>) {
        let x = self.x.floor() as i32;
        let z = self.z.floor() as i32;
        world
            .level
            .get_or_fetch_chunk(Vector2::new(x >> 4, z >> 4), |chunk| {
                let block_at = |y| {
                    chunk
                        .section
                        .get_block_absolute_y((x & 15) as usize, y, (z & 15) as usize)
                };
                let spawn_y = spawn_y(
                    |y| block_at(y).is_none_or(is_air),
                    world.min_y,
                    world.min_y + world.dimension.height,
                    max_height,
                );
                (spawn_y, block_at(spawn_y - 1))
            })
            .await
    }

    /// Vanilla `Position.isSafe`.
    async fn is_safe(&self, world: &World, max_height: i32) -> bool {
        let (spawn_y, ground) = self.read_column(world, max_height).await;
        let ground = BlockState::from_id_with_block(ground.unwrap_or(Block::AIR.default_state.id));
        spawn_y - 1 < max_height
            && !ground.1.is_liquid()
            && ground
                .0
                .has_tag(&tag::Block::MINECRAFT_ENTITIES_CAN_TELEPORT_TO)
    }
}

/// Vanilla `Position.getSpawnY`: the first non-air block, scanning down from
/// `max_height + 1`, that has two air blocks above it. `world_top` is the first y
/// above the world, where every block reads as air.
fn spawn_y(is_air_at: impl Fn(i32) -> bool, min_y: i32, world_top: i32, max_height: i32) -> i32 {
    let not_found = max_height.saturating_add(1);
    // Everything above the world is air, so starting there gives the same result
    // without scanning up to a huge `maxHeight`.
    let mut y = not_found.min(world_top + 1);
    let mut air_2_above = is_air_at(y);
    y -= 1;
    let mut air_1_above = is_air_at(y);
    while y > min_y {
        y -= 1;
        let current_is_air = is_air_at(y);
        if !current_is_air && air_1_above && air_2_above {
            return y + 1;
        }
        air_2_above = air_1_above;
        air_1_above = current_is_air;
    }
    not_found
}

struct SpreadArea {
    min_x: f64,
    min_z: f64,
    max_x: f64,
    max_z: f64,
}

/// One pass of vanilla `spreadPositions`' collision loop: pushes each pile away from
/// the piles closer than `spread_distance` and back into `area`. Returns whether any
/// pile moved and the smallest distance between two piles.
fn push_apart(piles: &mut [Pile], spread_distance: f64, area: &SpreadArea) -> (bool, f64) {
    let mut has_collisions = false;
    let mut min_distance = f64::INFINITY;
    for i in 0..piles.len() {
        let mut push = Pile::default();
        let mut collisions = 0;

        for j in 0..piles.len() {
            if i == j {
                continue;
            }
            let distance = piles[i].distance(&piles[j]);
            min_distance = min_distance.min(distance);
            if distance < spread_distance {
                collisions += 1;
                push.x += piles[j].x - piles[i].x;
                push.z += piles[j].z - piles[i].z;
            }
        }

        if collisions > 0 {
            push.x /= f64::from(collisions);
            push.z /= f64::from(collisions);
            let length = push.x.hypot(push.z);
            if length > 0.0 {
                piles[i].x -= push.x / length;
                piles[i].z -= push.z / length;
            } else {
                piles[i].randomize(area);
            }
            has_collisions = true;
        }

        if piles[i].clamp(area) {
            has_collisions = true;
        }
    }
    (has_collisions, min_distance)
}

/// Vanilla `spreadPositions`: pushes piles apart until every pair is at least
/// `spread_distance` apart, all are inside `area` and all stand somewhere safe.
/// On failure returns the smallest distance between two piles.
async fn spread_positions(
    world: &World,
    piles: &mut [Pile],
    spread_distance: f64,
    max_height: i32,
    area: &SpreadArea,
) -> Result<(), f64> {
    let mut has_collisions = true;
    let mut min_distance = f64::INFINITY;
    let mut iteration = 0;
    while iteration < MAX_ITERATIONS && has_collisions {
        (has_collisions, min_distance) = push_apart(piles, spread_distance, area);
        if !has_collisions {
            for pile in piles.iter_mut() {
                if !pile.is_safe(world, max_height).await {
                    pile.randomize(area);
                    has_collisions = true;
                }
            }
        }
        iteration += 1;
    }

    if iteration >= MAX_ITERATIONS {
        return Err(reported_min_distance(min_distance));
    }
    Ok(())
}

/// `spread_positions` for a `max_height` at the world floor, where `isSafe` can never
/// pass, so vanilla always runs out of iterations. Running the same loop without
/// reading chunks gives vanilla's reported distance while failing synchronously.
fn spread_positions_never_safe(piles: &mut [Pile], spread_distance: f64, area: &SpreadArea) -> f64 {
    let mut min_distance = f64::INFINITY;
    for _ in 0..MAX_ITERATIONS {
        let has_collisions;
        (has_collisions, min_distance) = push_apart(piles, spread_distance, area);
        if !has_collisions {
            for pile in piles.iter_mut() {
                pile.randomize(area);
            }
        }
    }
    reported_min_distance(min_distance)
}

/// Vanilla reports 0 when no two piles were compared.
const fn reported_min_distance(min_distance: f64) -> f64 {
    if min_distance.is_infinite() {
        0.0
    } else {
        min_distance
    }
}

/// Vanilla `setPlayerPositions`' result: the distance from each target's pile to the
/// closest other pile, averaged over the targets. A target whose pile has no other
/// pile adds `f64::MAX`, so teammates sharing the only pile average to infinity.
fn average_min_distance(piles: &[Pile], pile_of_target: &[usize]) -> f64 {
    if pile_of_target.len() < 2 {
        return 0.0;
    }
    let mut total = 0.0;
    for &index in pile_of_target {
        let mut closest = f64::MAX;
        for (other_index, other) in piles.iter().enumerate() {
            if other_index != index {
                closest = closest.min(piles[index].distance(other));
            }
        }
        total += closest;
    }
    #[expect(clippy::cast_precision_loss)]
    let count = pile_of_target.len() as f64;
    total / count
}

/// Assigns each target a pile. Vanilla `getNumberOfTeams` and `setPlayerPositions` give
/// each team one pile, in the order its first member appears among the targets, and
/// count every non-player as the same team as players without one.
fn assign_piles(targets: &[Arc<dyn EntityBase>], respect_teams: bool) -> (usize, Vec<usize>) {
    if !respect_teams {
        return (targets.len(), (0..targets.len()).collect());
    }
    let mut teams: Vec<Option<String>> = Vec::new();
    let mut pile_of_target = Vec::with_capacity(targets.len());
    for target in targets {
        let team = target.get_player().and_then(Player::get_team_name);
        let index = teams
            .iter()
            .position(|known| *known == team)
            .unwrap_or_else(|| {
                teams.push(team);
                teams.len() - 1
            });
        pile_of_target.push(index);
    }
    (teams.len(), pile_of_target)
}

/// Java's `Float.toString`, which vanilla's messages use for the center.
fn java_float_string(value: f32) -> String {
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    let magnitude = value.abs();
    if magnitude == 0.0 || (1e-3..1e7).contains(&magnitude) {
        // Debug prints the shortest round-trip digits with a `.0` on whole numbers.
        return format!("{value:?}");
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    if mantissa.contains('.') {
        format!("{mantissa}E{exponent}")
    } else {
        format!("{mantissa}.0E{exponent}")
    }
}

/// Java's `String.format(Locale.ROOT, "%.2f", value)`.
fn java_format_2f(value: f64) -> String {
    if value.is_infinite() {
        if value > 0.0 { "Infinity" } else { "-Infinity" }.to_string()
    } else {
        format!("{value:.2}")
    }
}

struct SpreadPlayersExecutor {
    has_max_height: bool,
}

impl CommandExecutor for SpreadPlayersExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let center = Vec2ArgumentType::get_vector2(context, ARG_CENTER)?;
        let spread_distance = f64::from(FloatArgumentType::get(context, ARG_SPREAD_DISTANCE)?);
        let max_range = FloatArgumentType::get(context, ARG_MAX_RANGE)?;
        let respect_teams = BoolArgumentType::get(context, ARG_RESPECT_TEAMS)?;
        let targets = EntityArgumentType::get_entities(context, ARG_TARGETS)?;

        // Vanilla's `Vec2` holds floats, and `center.x - maxRange` is float arithmetic.
        #[expect(clippy::cast_possible_truncation)]
        let (center_x, center_z) = (center.x as f32, center.y as f32);
        let area = SpreadArea {
            min_x: f64::from(center_x - max_range),
            min_z: f64::from(center_z - max_range),
            max_x: f64::from(center_x + max_range),
            max_z: f64::from(center_z + max_range),
        };

        let world = context.source.world().clone();
        let min_y = world.min_y;
        let max_height = if self.has_max_height {
            let val = IntegerArgumentType::get(context, ARG_MAX_HEIGHT)?;
            if val < min_y {
                return Err(INVALID_MAX_HEIGHT_ERROR_TYPE.create_without_context(
                    TextComponent::text(val.to_string()),
                    TextComponent::text(min_y.to_string()),
                ));
            }
            val
        } else {
            // Vanilla `getMaxY() + 1`.
            min_y + world.dimension.height
        };

        let (pile_count, pile_of_target) = assign_piles(&targets, respect_teams);
        let error_type = if respect_teams {
            &FAILED_TEAMS_ERROR_TYPE
        } else {
            &FAILED_ENTITIES_ERROR_TYPE
        };
        let spread_failure = move |min_distance: f64| {
            error_type.create_without_context(
                TextComponent::text(pile_count.to_string()),
                TextComponent::text(java_float_string(center_x)),
                TextComponent::text(java_float_string(center_z)),
                TextComponent::text(java_format_2f(min_distance)),
            )
        };

        // A float overflow leaves an infinite bound. Vanilla's piles then turn NaN or
        // infinite and land anywhere; here a random range cannot even be drawn. Fail the
        // way a spread does.
        if ![area.min_x, area.min_z, area.max_x, area.max_z]
            .iter()
            .all(|bound| bound.is_finite())
        {
            return Err(spread_failure(0.0));
        }

        let mut piles = vec![Pile::default(); pile_count];
        for pile in &mut piles {
            pile.randomize(&area);
        }

        // A safe ground block must be strictly below max_height.
        if max_height == min_y {
            let min_distance = spread_positions_never_safe(&mut piles, spread_distance, &area);
            return Err(spread_failure(min_distance));
        }

        // Vanilla loads and generates every chunk it checks. Pumpkin fetches chunks
        // asynchronously, so the spread finishes in a task and reports from there.
        let source = (*context.source).clone();
        context.server().clone().spawn_task(async move {
            if let Err(min_distance) =
                spread_positions(&world, &mut piles, spread_distance, max_height, &area).await
            {
                source.send_error(spread_failure(min_distance).message);
                return;
            }

            for (target, &index) in targets.iter().zip(&pile_of_target) {
                let pile = piles[index];
                let (y, _) = pile.read_column(&world, max_height).await;
                target.teleport_with_cause(
                    Vector3::new(pile.x.floor() + 0.5, f64::from(y), pile.z.floor() + 0.5),
                    None,
                    None,
                    world.clone(),
                    TeleportCause::Command,
                );
            }

            let average_distance = average_min_distance(&piles, &pile_of_target);

            let success_key = if respect_teams {
                translation::java::COMMANDS_SPREADPLAYERS_SUCCESS_TEAMS
            } else {
                translation::java::COMMANDS_SPREADPLAYERS_SUCCESS_ENTITIES
            };

            source.send_feedback(
                TextComponent::translate_cross(
                    success_key,
                    success_key,
                    [
                        TextComponent::text(pile_count.to_string()),
                        TextComponent::text(java_float_string(center_x)),
                        TextComponent::text(java_float_string(center_z)),
                        TextComponent::text(java_format_2f(average_distance)),
                    ],
                ),
                true,
            );
        });

        #[expect(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        Ok(pile_count as i32)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    dispatcher.register(
        command("spreadplayers", DESCRIPTION)
            .requires(PERMISSION)
            .then(
                argument(ARG_CENTER, Vec2ArgumentType::Default).then(
                    argument(ARG_SPREAD_DISTANCE, FloatArgumentType::with_min(0.0)).then(
                        argument(ARG_MAX_RANGE, FloatArgumentType::with_min(1.0))
                            .then(argument(ARG_RESPECT_TEAMS, BoolArgumentType).then(
                                argument(ARG_TARGETS, EntityArgumentType::Entities).executes(
                                    SpreadPlayersExecutor {
                                        has_max_height: false,
                                    },
                                ),
                            ))
                            .then(
                                literal("under").then(
                                    argument(ARG_MAX_HEIGHT, IntegerArgumentType::any()).then(
                                        argument(ARG_RESPECT_TEAMS, BoolArgumentType).then(
                                            argument(ARG_TARGETS, EntityArgumentType::Entities)
                                                .executes(SpreadPlayersExecutor {
                                                    has_max_height: true,
                                                }),
                                        ),
                                    ),
                                ),
                            ),
                    ),
                ),
            ),
    );
}
