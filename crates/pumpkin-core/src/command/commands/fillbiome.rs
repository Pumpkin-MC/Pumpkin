use crate::command::argument_builder::{ArgumentBuilder, argument, command, literal};
use crate::command::argument_types::coordinates::block_pos::{
    BlockPosArgumentType, OUT_OF_BOUNDS_ERROR_TYPE,
};
use crate::command::argument_types::resource_key::{BIOME_REGISTRY, ResourceKeyArgument};
use crate::command::argument_types::resource_or_tag::{ResourceOrTag, ResourceOrTagArgument};
use crate::command::context::command_context::CommandContext;
use crate::command::errors::error_types::CommandErrorType;
use crate::command::node::dispatcher::CommandDispatcher;
use crate::command::node::{CommandExecutor, CommandExecutorResult};
use crate::net::ClientPlatform;
use crate::net::java::chunk_data::{CChunkData, section_biomes};
use crate::net::java::chunk_frame::ChunkFrameSlot;
use crate::server::Server;
use crate::world::World;
use pumpkin_data::translation;
use pumpkin_util::PermissionLvl;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::permission::{Permission, PermissionDefault, PermissionRegistry};
use pumpkin_util::text::TextComponent;
use pumpkin_world::chunk::ChunkData;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use tracing::error;

const DESCRIPTION: &str = "Changes biomes of an area.";
const PERMISSION: &str = "minecraft:command.fillbiome";

const MAX_BIOME_BLOCKS: i64 = 32768;

static ERROR_TOOBIG: CommandErrorType<2> = CommandErrorType::new(
    translation::java::COMMANDS_FILLBIOME_TOOBIG,
    translation::java::COMMANDS_FILLBIOME_TOOBIG,
);

struct FillBiomeExecutor {
    has_replace: bool,
}

impl CommandExecutor for FillBiomeExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let from_pos = BlockPosArgumentType::get_block_pos(context, "from")?;
        let to_pos = BlockPosArgumentType::get_block_pos(context, "to")?;

        let world = context.world();
        if !world.is_in_build_limit(from_pos) || !world.is_in_build_limit(to_pos) {
            return Err(OUT_OF_BOUNDS_ERROR_TYPE.create_without_context());
        }

        let min_x = from_pos.0.x.min(to_pos.0.x);
        let max_x = from_pos.0.x.max(to_pos.0.x);
        let min_y = from_pos.0.y.min(to_pos.0.y);
        let max_y = from_pos.0.y.max(to_pos.0.y);
        let min_z = from_pos.0.z.min(to_pos.0.z);
        let max_z = from_pos.0.z.max(to_pos.0.z);

        let biome_min_x = min_x >> 2;
        let biome_max_x = max_x >> 2;
        let biome_min_y = min_y >> 2;
        let biome_max_y = max_y >> 2;
        let biome_min_z = min_z >> 2;
        let biome_max_z = max_z >> 2;

        let volume = (biome_max_x - biome_min_x + 1) as i64
            * (biome_max_y - biome_min_y + 1) as i64
            * (biome_max_z - biome_min_z + 1) as i64;

        if volume > MAX_BIOME_BLOCKS {
            return Err(ERROR_TOOBIG.create_without_context_args_slice(&[
                TextComponent::text(MAX_BIOME_BLOCKS.to_string()),
                TextComponent::text(volume.to_string()),
            ]));
        }

        let target_biome = ResourceKeyArgument::get_biome(context, "biome")?;

        let replace_biomes = if self.has_replace {
            Some(context.get_argument::<ResourceOrTag>("filter")?.biome_ids())
        } else {
            None
        };

        let mut chunk_modifications: FxHashMap<Vector2<i32>, Vec<(usize, usize, usize)>> =
            FxHashMap::default();
        for y in biome_min_y..=biome_max_y {
            for z in biome_min_z..=biome_max_z {
                for x in biome_min_x..=biome_max_x {
                    let chunk_pos = Vector2::new(x >> 2, z >> 2);
                    let rel_x = (x & 3) as usize;
                    let rel_z = (z & 3) as usize;
                    let rel_y = (y - (world.min_y >> 2)) as usize;
                    chunk_modifications
                        .entry(chunk_pos)
                        .or_default()
                        .push((rel_x, rel_y, rel_z));
                }
            }
        }

        let target_biome_id = target_biome.id;
        let world = context.world().clone();

        let mut changed_count = 0;
        for (chunk_pos, mods) in chunk_modifications {
            let result = world.level.read_chunk_sync(&chunk_pos, |chunk| {
                let mut local_count = 0;
                let mut modified = false;
                for &(rel_x, rel_y, rel_z) in &mods {
                    let section_index = rel_y / 4;
                    let scale_y = rel_y % 4;
                    if let Some(current_id) =
                        chunk
                            .section
                            .get_noise_biome(section_index, rel_x, scale_y, rel_z)
                        && replace_biomes
                            .as_ref()
                            .is_none_or(|replace| replace.contains(&current_id))
                    {
                        chunk
                            .section
                            .set_relative_biome(rel_x, rel_y, rel_z, target_biome_id);
                        local_count += 1;
                        modified = true;
                    }
                }
                (local_count, modified.then(|| chunk.clone()))
            });

            if let Some((count, Some(chunk))) = result {
                changed_count += count;
                resend_chunk(context.server(), &world, &chunk, chunk_pos);
            }
        }

        let msg = TextComponent::translate_cross(
            translation::java::COMMANDS_FILLBIOME_SUCCESS_COUNT,
            translation::java::COMMANDS_FILLBIOME_SUCCESS_COUNT,
            [
                TextComponent::text(changed_count.to_string()),
                TextComponent::text(min_x.to_string()),
                TextComponent::text(min_y.to_string()),
                TextComponent::text(min_z.to_string()),
                TextComponent::text(max_x.to_string()),
                TextComponent::text(max_y.to_string()),
                TextComponent::text(max_z.to_string()),
            ],
        );
        context.source.send_feedback(msg, true);

        Ok(changed_count)
    }
}

fn resend_chunk(server: &Server, world: &World, chunk: &ChunkData, pos: Vector2<i32>) {
    let biomes = section_biomes(chunk, &world.level);
    let packet = CChunkData::new(chunk, &biomes, world.dimension.has_skylight);
    let settings = world.anti_xray.load_full();

    // A biome refresh sends the whole chunk. Encode at most once per view.
    let mut raw = (None, ChunkFrameSlot::default());
    let mut masked = (None, ChunkFrameSlot::default());
    let players = world.players.load_full();
    let threshold = settings
        .frame_threshold(server)
        .filter(|_| players.len() > 1);
    for player in players.iter() {
        let ClientPlatform::Java(client) = player.client.as_ref() else {
            continue;
        };
        if !player
            .watched_section
            .load()
            .is_within_distance(pos.x, pos.y)
        {
            continue;
        }
        let view = settings.view_for(client, server);
        let (payload, frame) = if view.is_some() {
            &mut masked
        } else {
            &mut raw
        };
        if let Some((data, missing)) = payload.get_or_insert_with(|| {
            packet
                .encode(&world.level.loaded_chunks, view.map(Arc::as_ref))
                .inspect_err(|err| error!("Failed to write chunk data: {err:?}"))
                .ok()
        }) && settings.view_for(client, server).is_some() == view.is_some()
            && std::ptr::eq(player.world().as_ref(), world)
            && settings.same_rules(&world.anti_xray.load())
            && client.try_enqueue_packet_with_frame(
                data.clone(),
                threshold
                    .is_some_and(|min| data.len() >= min)
                    .then_some(frame),
            )
            && (!missing.faces.is_empty()
                || (settings.rules.is_some() && settings.config.use_permission))
        {
            let mut sender = player
                .chunk_sender
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if std::ptr::eq(player.world().as_ref(), world)
                && sender.is_chunk_sent(&pos)
                && settings.same_rules(&world.anti_xray.load())
            {
                // A temporary bypass between ticks must not leave a raw copy behind.
                sender.sync_anti_xray(view);
                if !missing.faces.is_empty() {
                    sender.track_missing_faces(pos, missing.clone(), &world.level.loaded_chunks);
                }
            }
        }
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Two),
    ));

    let builder = command("fillbiome", DESCRIPTION).requires(PERMISSION).then(
        argument("from", BlockPosArgumentType).then(
            argument("to", BlockPosArgumentType).then(
                argument("biome", ResourceKeyArgument(BIOME_REGISTRY))
                    .executes(FillBiomeExecutor { has_replace: false })
                    .then(
                        literal("replace").then(
                            argument("filter", ResourceOrTagArgument(BIOME_REGISTRY.clone()))
                                .executes(FillBiomeExecutor { has_replace: true }),
                        ),
                    ),
            ),
        ),
    );

    dispatcher.register(builder);
}
