use std::sync::Arc;

use crate::world::{
    DefaultExplosionDamageCalculator, Explosion, ExplosionDamageCalculator, ExplosionInteraction,
    World,
};
use pumpkin_data::block_properties::RespawnAnchorLikeProperties;
use pumpkin_data::damage::DamageType;
use pumpkin_data::item::Item;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockState, fluid::FluidState, tag, translation};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

use crate::block::registry::BlockActionResult;
use crate::block::{
    BlockBehaviour, GetComparatorOutputArgs, NormalUseArgs, PathComputationType, UseWithItemArgs,
};

/// Vanilla `RespawnAnchorBlock.MAX_CHARGES`.
const MAX_CHARGES: u8 = 4;

/// Gives the spot of an exploding anchor the blast resistance of the water around it.
struct FloodedAnchorDamageCalculator {
    anchor: BlockPos,
}

impl ExplosionDamageCalculator for FloodedAnchorDamageCalculator {
    fn get_block_explosion_resistance(
        &self,
        explosion: &Explosion,
        world: &World,
        pos: &BlockPos,
        block: &Block,
        fluid: &FluidState,
    ) -> Option<f32> {
        if *pos == self.anchor {
            return Some(Block::WATER.blast_resistance);
        }
        DefaultExplosionDamageCalculator
            .get_block_explosion_resistance(explosion, world, pos, block, fluid)
    }
}

#[pumpkin_block("minecraft:respawn_anchor")]
pub struct RespawnAnchorBlock;

impl RespawnAnchorBlock {
    /// Whether water is above `pos` or would flow into it from the side.
    fn is_flooded(world: &World, pos: &BlockPos) -> bool {
        let is_water =
            |pos: &BlockPos| world.fluid_state_has_tag(pos, &tag::Fluid::MINECRAFT_WATER);
        is_water(&pos.up())
            || BlockDirection::horizontal().into_iter().any(|side| {
                let side = pos.offset(side.to_offset());
                let (_, fluid) = world.get_fluid_and_fluid_state(&side);
                is_water(&side)
                    && (fluid.is_source || (fluid.level >= 2 && !is_water(&side.down())))
            })
    }
}

impl BlockBehaviour for RespawnAnchorBlock {
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let mut props = RespawnAnchorLikeProperties::from_state_id(state_id);

        if args.item_stack.item.id != Item::GLOWSTONE.id || props.charges >= MAX_CHARGES {
            if *args.equipment_slot == pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND
                && args.player.inventory().off_hand_item().item.id == Item::GLOWSTONE.id
                && props.charges < MAX_CHARGES
            {
                return BlockActionResult::Pass;
            }
            return BlockActionResult::PassToDefaultBlockAction;
        }

        props.charges += 1;
        args.world.set_block_state(
            args.position,
            props.to_state_id(args.block),
            BlockFlags::NOTIFY_ALL,
        );
        args.world.emit_game_event(
            pumpkin_data::game_event::GameEvent::BlockChange.name(),
            args.position.to_centered_f64(),
        );

        args.item_stack
            .decrement_unless_creative(args.player.gamemode.load(), 1);

        args.world.play_sound(
            Sound::BlockRespawnAnchorCharge,
            SoundCategory::Blocks,
            &args.position.to_f64(),
        );

        BlockActionResult::Success
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        let state_id = args.world.get_block_state_id(args.position);
        let props = RespawnAnchorLikeProperties::from_state_id(state_id);

        if props.charges == 0 {
            return BlockActionResult::Pass;
        }

        if !args.world.dimension.respawn_anchor_works {
            args.world.break_block(
                args.position,
                None,
                BlockFlags::NOTIFY_ALL | BlockFlags::SKIP_DROPS,
            );
            let center_pos = args.position.to_centered_f64();
            let mut explosion = Explosion::new(
                5.0,
                center_pos,
                args.world
                    .get_block_interaction(ExplosionInteraction::Block),
            )
            .with_damage_type(DamageType::BAD_RESPAWN_POINT)
            .with_fire();
            if Self::is_flooded(args.world, args.position) {
                explosion =
                    explosion.with_damage_calculator(Arc::new(FloodedAnchorDamageCalculator {
                        anchor: *args.position,
                    }));
            }
            args.world.run_explosion(&explosion);
            return BlockActionResult::SuccessServer;
        }

        let player = args.player;
        let world = args.world;
        let pos = *args.position;
        if player.set_respawn_point(world.dimension.clone(), pos, 0.0, 0.0, false) {
            world.play_sound(
                Sound::BlockRespawnAnchorSetSpawn,
                SoundCategory::Blocks,
                &pos.to_f64(),
            );

            player.send_system_message(&pumpkin_macros::translate_cross!(
                translation::java::BLOCK_MINECRAFT_SET_SPAWN,
                translation::bedrock::TILE_BED_RESPAWNSET
            ));
            return BlockActionResult::SuccessServer;
        }

        BlockActionResult::Consume
    }

    /// Charges scale over the full signal range, so each charge is worth 15 / 4.
    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        let props = RespawnAnchorLikeProperties::from_state_id(args.state.id);
        Some(props.charges * 15 / MAX_CHARGES)
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::BlockHitResult;
    use crate::entity::ai::test_support;
    use pumpkin_data::{BlockStateId, block_properties::WaterLikeProperties, dimension::Dimension};
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn water_that_would_flow_in_contains_the_blast() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Clicker")?;
        let anchor = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(anchor.chunk_position(), ChunkData::empty_sync(0, 0));
        let area = || {
            (0..16).flat_map(|x| {
                (60..76).flat_map(move |y| (0..16).map(move |z| BlockPos::new(x, y, z)))
            })
        };
        let set = |pos: &BlockPos, state: BlockStateId| {
            world.set_block_state(pos, state, BlockFlags::FORCE_STATE);
        };
        let water = |level| WaterLikeProperties { level }.to_state_id(&Block::WATER);
        let charged =
            RespawnAnchorLikeProperties { charges: 1 }.to_state_id(&Block::RESPAWN_ANCHOR);
        let side = anchor.offset(BlockDirection::North.to_offset());

        // Water levels count down: 0 is a source, 6 has an amount of 2 and 7 an amount of 1.
        for (name, placed, contained) in [
            ("dry", vec![], false),
            ("source beside", vec![(side, water(0))], true),
            ("flow beside", vec![(side, water(6))], true),
            ("thin flow beside", vec![(side, water(7))], false),
            (
                "flow beside that falls",
                vec![(side, water(6)), (side.down(), water(0))],
                false,
            ),
            ("thin flow above", vec![(anchor.up(), water(7))], true),
            ("source below", vec![(anchor.down(), water(0))], false),
        ] {
            for pos in area() {
                let block = if pos.0.y < 65 {
                    &Block::STONE
                } else {
                    &Block::AIR
                };
                set(&pos, block.default_state.id);
            }
            for (pos, state) in placed {
                set(&pos, state);
            }
            set(&anchor, charged);
            let before = area()
                .filter(|pos| world.get_block(pos) == &Block::STONE)
                .count();

            world.block_registry.on_use(
                &Block::RESPAWN_ANCHOR,
                &player,
                &anchor,
                &BlockHitResult {
                    face: &BlockDirection::Up,
                    cursor_pos: &Vector3::new(0.5, 1.0, 0.5),
                },
                &server,
                &world,
            );

            assert!(world.get_block(&anchor) != &Block::RESPAWN_ANCHOR);
            let after = area()
                .filter(|pos| world.get_block(pos) == &Block::STONE)
                .count();
            assert_eq!(before == after, contained, "{name}: {before} to {after}");
            if contained {
                assert!(
                    area().all(|pos| world.get_block(&pos) != &Block::FIRE),
                    "{name}"
                );
            }
        }
        world.level.shutdown().await;
        Ok(())
    }
}
