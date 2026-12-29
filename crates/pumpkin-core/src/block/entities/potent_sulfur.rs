use std::sync::{
    Arc, Weak,
    atomic::{AtomicI32, AtomicI64, Ordering},
};

use pumpkin_data::{
    Block, BlockState,
    block_properties::{PotentSulfurLikeProperties, PotentSulfurState},
    effect::StatusEffect,
    game_event::GameEvent,
    potion::Effect,
    tag::{self, Taggable},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3},
    random::{RandomImpl, xoroshiro128::Xoroshiro},
};
use pumpkin_world::{
    clip::{ClipBlock, ClipContext, ClipFluid},
    world::BlockFlags,
};

use super::BlockEntity;
use crate::{
    block::blocks::potent_sulfur::PotentSulfurBlock,
    entity::player::Player,
    world::{World, game_event::GameEventContext},
};

const ALLOWED_WATER_BLOCKS_ABOVE: i32 = 4;
const EFFECT_APPLICATION_FREQUENCY_TICKS: i64 = 10;
const EFFECT_DURATION_IN_TICKS: i32 = 80;
const EFFECT_RANGE: f64 = 3.0;
const GEYSER_BASE_LAUNCH_SPEED: f32 = 0.3;
const GEYSER_LAUNCH_FORCE: f32 = 0.2;
const GEYSER_SALT: i64 = -904_011_478;

pub struct PotentSulfurBlockEntity {
    pub position: BlockPos,
    pub waiting_countdown: AtomicI32,
    pub(crate) eruption_tick: AtomicI64,
}

impl BlockEntity for PotentSulfurBlockEntity {
    fn resource_location(&self) -> &'static str {
        Self::ID
    }

    fn get_position(&self) -> BlockPos {
        self.position
    }

    fn from_nbt(nbt: &NbtCompound, position: BlockPos) -> Self {
        let sulfur = Self::new(position);
        sulfur.load_additional(nbt);
        sulfur
    }

    fn write_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_int("countdown", self.waiting_countdown.load(Ordering::Relaxed));
    }

    fn has_unsaved_changes(&self, saved: &NbtCompound) -> bool {
        saved.get_int("countdown") != Some(self.waiting_countdown.load(Ordering::Relaxed))
    }

    fn set_world(&self, world: Weak<World>) {
        if let Some(world) = world.upgrade() {
            let _ = self.eruption_tick.compare_exchange(
                -1,
                world.get_world_age(),
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    }

    fn is_ticking(&self) -> bool {
        true
    }

    fn requires_serial_tick(&self) -> bool {
        // Adjacent geysers can add velocity to the same entity in one tick.
        true
    }

    fn tick(&self, world: &Arc<World>) {
        let (block, state) = world.get_block_and_state(&self.position);
        if block != &Block::POTENT_SULFUR {
            return;
        }
        // Use the state at tick entry for both callbacks, even when the countdown switches it.
        let props = PotentSulfurLikeProperties::from_state_id(state.id);
        match props.potent_sulfur_state {
            PotentSulfurState::Dry => {}
            PotentSulfurState::Wet => self.tick_nausea(world),
            PotentSulfurState::Dormant => {
                self.tick_countdown(world, state, props);
                self.tick_nausea(world);
            }
            PotentSulfurState::Erupting => {
                self.launch_entities(world);
                self.tick_countdown(world, state, props);
            }
            PotentSulfurState::Continuous => self.launch_entities(world),
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl PotentSulfurBlockEntity {
    pub const ID: &'static str = "minecraft:potent_sulfur";

    #[must_use]
    pub const fn new(position: BlockPos) -> Self {
        Self {
            position,
            waiting_countdown: AtomicI32::new(-1),
            eruption_tick: AtomicI64::new(-1),
        }
    }

    pub(crate) fn load_additional(&self, nbt: &NbtCompound) {
        if let Some(countdown) = nbt.get_numeric_int("countdown") {
            self.waiting_countdown.store(countdown, Ordering::Relaxed);
        }
    }

    fn is_geyser_passable_block(world: &World, pos: &BlockPos, state: &BlockState) -> bool {
        if state.id.to_block() == &Block::MOVING_PISTON {
            return world.moving_piston_collision_shapes(pos).is_empty();
        }
        // The position context is below the tested block, so scaffolding has no collision.
        state.is_air()
            || state.id.to_block() == &Block::WATER
            || state.id.to_block() == &Block::SCAFFOLDING
            || state.collision_shapes.is_empty()
    }

    #[must_use]
    pub fn find_noxious_gas_source_block(world: &World, origin: BlockPos) -> Option<BlockPos> {
        let mut pos = origin.up();
        for _ in 0..=ALLOWED_WATER_BLOCKS_ABOVE {
            let state = world.get_block_state(&pos);
            if !Self::is_geyser_passable_block(world, &pos, state) {
                return None;
            }
            if !PotentSulfurBlock::is_water_source_block(state.id) {
                return Some(pos);
            }
            pos = pos.up();
        }
        None
    }

    fn tick_nausea(&self, world: &World) {
        if world.get_world_age() % EFFECT_APPLICATION_FREQUENCY_TICKS != 0 {
            return;
        }
        let Some(source) = Self::find_noxious_gas_source_block(world, self.position) else {
            return;
        };
        let area = BoundingBox::from_block(&source).expand(2.5, 0.0, 2.5);
        for entity in world.get_all_at_box(&area) {
            if let Some(living) = entity.get_living_entity()
                && !entity.is_spectator()
                && living.is_alive()
                && Self::can_be_reached_by_noxious_gas(world, source, living.entity.get_eye_pos())
            {
                living.add_effect(Effect {
                    effect_type: &StatusEffect::NAUSEA,
                    duration: EFFECT_DURATION_IN_TICKS,
                    amplifier: 0,
                    ambient: true,
                    show_particles: true,
                    show_icon: true,
                    blend: false,
                });
            }
        }
    }

    fn can_be_reached_by_noxious_gas(world: &World, source: BlockPos, eye: Vector3<f64>) -> bool {
        let eye_block = BlockPos::floored_v(eye);
        if !Self::is_geyser_passable_block(world, &eye_block, world.get_block_state(&eye_block))
            || eye.squared_distance_to_vec(&source.to_centered_f64()) > EFFECT_RANGE * EFFECT_RANGE
            || !PotentSulfurBlock::is_water_source_block(
                world.get_block_state_id(&eye_block.down()),
            )
        {
            return false;
        }
        world
            .clip(&ClipContext::new(
                source.down().to_centered_f64(),
                eye.add_raw(0.0, -1.0, 0.0),
                ClipBlock::Collider,
                ClipFluid::None,
            ))
            .is_miss
    }

    fn tick_countdown(
        &self,
        world: &Arc<World>,
        state: &'static BlockState,
        mut props: PotentSulfurLikeProperties,
    ) {
        if world.get_world_age() % 20 != 0 {
            return;
        }
        let Some(source) = Self::find_noxious_gas_source_block(world, self.position) else {
            return;
        };
        let dormant = props.potent_sulfur_state == PotentSulfurState::Dormant;
        let mut countdown = self.waiting_countdown.load(Ordering::Relaxed);
        if countdown <= 0 {
            let water_blocks = source.0.y - self.position.0.y - 1;
            let pos = self.position.0;
            let mut rng = Xoroshiro::from_seed(world.level.seed.0 ^ GEYSER_SALT as u64)
                .next_splitter()
                .split_pos(pos.x, pos.y, pos.z);
            countdown = if dormant {
                10 * (water_blocks - 1) + rng.next_inbetween_i32(15, 30)
            } else {
                let _ = rng.next_i32();
                water_blocks - 1 + rng.next_inbetween_i32(1, 2)
            };
        }
        if countdown > 0 {
            countdown -= 1;
        }
        self.waiting_countdown.store(countdown, Ordering::Relaxed);
        if countdown == 0 {
            props.potent_sulfur_state = if dormant {
                PotentSulfurState::Erupting
            } else {
                PotentSulfurState::Dormant
            };
            world.set_block_state(
                &self.position,
                props.to_state_id(&Block::POTENT_SULFUR),
                BlockFlags::NOTIFY_ALL,
            );
            if !dormant {
                world.emit_game_event_with_context(
                    GameEvent::BlockDeactivate.name(),
                    self.position.to_centered_f64(),
                    &GameEventContext::new(None, Some(state)),
                );
            }
        }
    }

    fn launch_entities(&self, world: &World) {
        let Some(source) = Self::find_noxious_gas_source_block(world, self.position) else {
            return;
        };
        let water_blocks = source.0.y - self.position.0.y - 1;
        let bottom = self.position.up();
        let max_height = 6 * water_blocks;
        let height = (0..max_height)
            .find(|&i| {
                let pos = bottom.up_height(i);
                !Self::is_geyser_passable_block(world, &pos, world.get_block_state(&pos))
            })
            .unwrap_or(max_height);
        let area = BoundingBox::from_block(&bottom).expand_towards(0.0, f64::from(height - 1), 0.0);
        let max_speed = f64::from(GEYSER_BASE_LAUNCH_SPEED) + f64::from(water_blocks) * 0.1;
        for entity in world.get_all_at_box(&area) {
            let base = entity.get_entity();
            if entity.is_spectator()
                || !base.is_alive()
                || entity
                    .get_living_entity()
                    .is_some_and(|living| !living.is_alive())
            {
                continue;
            }
            let mut velocity = base.velocity.load();
            base.check_fall_distance_accumulation();
            // Players simulate on both sides. Player-controlled vehicles simulate on the client.
            if entity
                .get_player()
                .map_or_else(|| entity.is_client_authoritative(), Player::is_flying)
                || base.has_vehicle()
                || base
                    .entity_type
                    .has_tag(&tag::EntityType::MINECRAFT_NOT_AFFECTED_BY_GEYSERS)
                || velocity.y >= max_speed
            {
                continue;
            }
            velocity.y += f64::from(GEYSER_LAUNCH_FORCE);
            base.velocity.store(velocity);
        }
    }
}
