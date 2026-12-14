use pumpkin_data::damage::DamageType;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{Block, BlockDirection};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;
use rustc_hash::FxHashSet;

use crate::entity::effects::MobEffect;
use crate::entity::living::LivingEntity;

pub struct WeavingMobEffect;

impl WeavingMobEffect {
    pub const MIN_COBWEBS: usize = 2;
    pub const MAX_COBWEBS: usize = 3;
    const POSITIONS_TO_SAMPLE: usize = 15;
    const SPREAD_RADIUS: i32 = 1;
}

impl MobEffect for WeavingMobEffect {
    fn on_mob_death(&self, living: &LivingEntity, _amplifier: u8, _damage_type: &DamageType) {
        let world = living.entity.world.load();

        // Check if mob griefing is enabled or if player
        let mob_griefing = world.level_info.load().game_rules.mob_griefing;
        if !living.is_player() && !mob_griefing {
            return;
        }

        let center_pos = living.entity.block_pos.load();
        let cobweb_count = rand::random_range(Self::MIN_COBWEBS..=Self::MAX_COBWEBS);

        let mut positions_to_transform = FxHashSet::default();

        // Vanilla `BlockPos.randomInCube`
        for _ in 0..Self::POSITIONS_TO_SAMPLE {
            let offset = Vector3::new(
                rand::random_range(-Self::SPREAD_RADIUS..=Self::SPREAD_RADIUS),
                rand::random_range(-Self::SPREAD_RADIUS..=Self::SPREAD_RADIUS),
                rand::random_range(-Self::SPREAD_RADIUS..=Self::SPREAD_RADIUS),
            );
            let target_pos = BlockPos(center_pos.0 + offset);
            let below_pos = target_pos.down();

            if world.get_block_state(&target_pos).replaceable()
                && world
                    .get_block_state(&below_pos)
                    .is_side_solid(BlockDirection::Up)
                && positions_to_transform.insert(target_pos)
                && positions_to_transform.len() >= cobweb_count
            {
                break;
            }
        }

        for target_pos in positions_to_transform {
            world.set_block_state(
                &target_pos,
                Block::COBWEB.default_state.id,
                BlockFlags::NOTIFY_ALL,
            );
            world.sync_world_event(WorldEvent::AnimationSpawnCobweb, target_pos, 0);
        }
    }
}
