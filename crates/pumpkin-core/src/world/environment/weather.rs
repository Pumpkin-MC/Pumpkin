use crate::entity::EntityBase;
use crate::world::World;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::poi_type::PoiType;
use pumpkin_data::{Block, entity::EntityType};
use pumpkin_protocol::java::client::play::{CGameEvent, GameEvent};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};
use pumpkin_world::chunk::ChunkHeightmapType::{MotionBlocking, WorldSurface};
use pumpkin_world::world::BlockAccessor;
use pumpkin_world::world::BlockFlags;
use rand::{RngExt, rng};
use std::sync::Arc;
use tracing::warn;

// Weather timing constants
const RAIN_DELAY_MIN: i32 = 12_000;
const RAIN_DELAY_MAX: i32 = 180_000;
const RAIN_DURATION_MIN: i32 = 12_000;
const RAIN_DURATION_MAX: i32 = 24_000;
const THUNDER_DELAY_MIN: i32 = 12_000;
const THUNDER_DELAY_MAX: i32 = 180_000;
const THUNDER_DURATION_MIN: i32 = 3_600;
const THUNDER_DURATION_MAX: i32 = 15_600;

const WEATHER_TRANSITION_SPEED: f32 = 0.01;

/// Keeps weather packets in the order the world changed, even when a packet
/// callback changes the weather again.
#[derive(Default)]
pub(in crate::world) struct WeatherPacketQueue {
    pending: std::collections::VecDeque<CGameEvent>,
    sending: bool,
}

impl World {
    pub(crate) fn update_weather<T, P: IntoIterator<Item = CGameEvent>>(
        &self,
        change: impl FnOnce(&mut Weather) -> (T, P),
    ) -> Result<T, String> {
        self.update_weather_with(change, |packet| self.broadcast_packet_all(packet))
    }

    fn update_weather_with<T, P: IntoIterator<Item = CGameEvent>>(
        &self,
        change: impl FnOnce(&mut Weather) -> (T, P),
        mut send: impl FnMut(&CGameEvent),
    ) -> Result<T, String> {
        let queue = || {
            self.weather_packet_queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        };
        let (value, send_pending) = self.level.coordinate_world_sync(|| {
            let mut weather = self
                .weather
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let (value, packets) = change(&mut weather);
            let mut packets = packets.into_iter().peekable();
            if packets.peek().is_none() {
                return (value, false);
            }
            let mut queue = queue();
            queue.pending.extend(packets);
            let sending = std::mem::replace(&mut queue.sending, true);
            (value, !sending)
        })?;
        // A packet callback may need the weather lock. Release it before
        // sending and let the first sender drain any packets the callback adds.
        if send_pending {
            loop {
                let mut queue = queue();
                let Some(packet) = queue.pending.pop_front() else {
                    queue.sending = false;
                    break;
                };
                drop(queue);
                send(&packet);
            }
        }
        Ok(value)
    }
}

pub struct Weather {
    pub clear_weather_time: i32,
    pub raining: bool,
    pub rain_time: i32,
    pub thundering: bool,
    pub thunder_time: i32,

    pub rain_level: f32,
    pub old_rain_level: f32,
    pub thunder_level: f32,
    pub old_thunder_level: f32,

    pub weather_cycle_enabled: bool,
}

impl Default for Weather {
    fn default() -> Self {
        Self::new()
    }
}

impl Weather {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            clear_weather_time: 0,
            raining: false,
            rain_time: 0,
            thundering: false,
            thunder_time: 0,
            rain_level: 0.0,
            old_rain_level: 0.0,
            thunder_level: 0.0,
            old_thunder_level: 0.0,
            weather_cycle_enabled: true,
        }
    }

    /// Returns a rain transition packet to send after releasing the world locks.
    pub fn set_weather_parameters(
        &mut self,
        clear_time: i32,
        rain_time: i32,
        raining: bool,
        thundering: bool,
    ) -> Option<CGameEvent> {
        let was_raining = self.raining;

        self.clear_weather_time = clear_time;
        self.rain_time = rain_time;
        self.thunder_time = rain_time;
        self.raining = raining;
        self.thundering = thundering;

        (was_raining != raining).then(|| {
            CGameEvent::new(
                if raining {
                    GameEvent::BeginRaining
                } else {
                    GameEvent::EndRaining
                },
                0.0,
            )
        })
    }

    /// Returns rain and thunder level packets in broadcast order.
    pub fn tick_weather(&mut self, world: &World) -> [Option<CGameEvent>; 2] {
        if !world.can_have_weather() {
            return [None, None];
        }
        if self.should_advance_cycle(world) {
            self.advance_weather_cycle();
        }

        // Update visual transitions
        self.old_rain_level = self.rain_level;
        self.old_thunder_level = self.thunder_level;

        if self.raining {
            self.rain_level = (self.rain_level + WEATHER_TRANSITION_SPEED).min(1.0);
        } else {
            self.rain_level = (self.rain_level - WEATHER_TRANSITION_SPEED).max(0.0);
        }

        if self.thundering {
            self.thunder_level = (self.thunder_level + WEATHER_TRANSITION_SPEED).min(1.0);
        } else {
            self.thunder_level = (self.thunder_level - WEATHER_TRANSITION_SPEED).max(0.0);
        }

        [
            ((self.old_rain_level - self.rain_level).abs() > f32::EPSILON)
                .then(|| CGameEvent::new(GameEvent::RainLevelChange, self.rain_level)),
            ((self.old_thunder_level - self.thunder_level).abs() > f32::EPSILON)
                .then(|| CGameEvent::new(GameEvent::ThunderLevelChange, self.thunder_level)),
        ]
    }

    pub(in crate::world) fn should_advance_cycle(&self, world: &World) -> bool {
        self.weather_cycle_enabled && world.level_info.load().game_rules.advance_weather
    }

    fn advance_weather_cycle(&mut self) {
        if self.clear_weather_time > 0 {
            self.clear_weather_time -= 1;
            self.thunder_time = i32::from(!self.thundering);
            self.rain_time = i32::from(!self.raining);
            self.thundering = false;
            self.raining = false;
        } else {
            // Handle thunder timing
            if self.thunder_time > 0 {
                self.thunder_time -= 1;
                if self.thunder_time == 0 {
                    self.thundering = !self.thundering;
                }
            } else if self.thundering {
                self.thunder_time =
                    rand::rng().random_range(THUNDER_DURATION_MIN..=THUNDER_DURATION_MAX);
            } else {
                self.thunder_time = rand::rng().random_range(THUNDER_DELAY_MIN..=THUNDER_DELAY_MAX);
            }

            // Handle rain timing
            if self.rain_time > 0 {
                self.rain_time -= 1;
                if self.rain_time == 0 {
                    self.raining = !self.raining;
                }
            } else if self.raining {
                self.rain_time = rand::rng().random_range(RAIN_DURATION_MIN..=RAIN_DURATION_MAX);
            } else {
                self.rain_time = rand::rng().random_range(RAIN_DELAY_MIN..=RAIN_DELAY_MAX);
            }
        }
    }

    pub fn reset_weather_cycle(&mut self) -> Option<CGameEvent> {
        self.set_weather_parameters(0, 0, false, false)
    }
}

impl Clone for Weather {
    fn clone(&self) -> Self {
        Self {
            clear_weather_time: self.clear_weather_time,
            raining: self.raining,
            rain_time: self.rain_time,
            thundering: self.thundering,
            thunder_time: self.thunder_time,
            rain_level: self.rain_level,
            old_rain_level: self.old_rain_level,
            thunder_level: self.thunder_level,
            old_thunder_level: self.old_thunder_level,
            weather_cycle_enabled: self.weather_cycle_enabled,
        }
    }
}

const LIGHTNING_ROD_SEARCH_RADIUS: i32 = 128;

impl World {
    pub(in crate::world) fn tick_chunk_weather(
        self: &Arc<Self>,
        chunk_pos: Vector2<i32>,
        random_tick_speed: i64,
    ) {
        if !self.level.is_chunk_loaded(&chunk_pos) {
            return;
        }
        let mut rand_gen = rng();
        if self.is_raining() && self.is_thundering() && rand_gen.random_range(0..100_000) == 0 {
            self.tick_thunder(chunk_pos);
        }
        Self::sample_precipitation(&mut rand_gen, chunk_pos, random_tick_speed, |pos| {
            self.tick_precipitation(pos);
        });
    }

    pub fn tick_precipitation(self: &Arc<Self>, pos: BlockPos) {
        let top_pos = BlockPos::new(
            pos.0.x,
            self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1,
            pos.0.z,
        );
        let below_pos = top_pos.down();
        let biome = self.get_biome(&top_pos);

        if self.should_freeze_at(biome, &below_pos) {
            crate::block::fluid::form_from_fluid(self, &below_pos, &Block::WATER, &Block::ICE);
        }

        if !self.is_raining() {
            return;
        }

        let max_snow_height = self
            .level_info
            .load()
            .game_rules
            .max_snow_accumulation_height;
        if max_snow_height > 0 && self.should_snow_at(biome, &top_pos) {
            let (top_block, top_state_id) = self.get_block_and_state_id(&top_pos);
            let next_snow_state = if top_block == &Block::SNOW {
                let mut props =
                    pumpkin_data::block_properties::SnowLikeProperties::from_state_id(top_state_id);
                let cap = max_snow_height.min(8) as u8;
                (props.layers < cap).then(|| {
                    props.layers += 1;
                    props.to_state_id(&Block::SNOW)
                })
            } else {
                Some(Block::SNOW.default_state.id)
            };
            if let Some(new_state_id) = next_snow_state {
                let event = crate::plugin::api::events::block::block_form::BlockFormEvent::new(
                    self.clone(),
                    top_pos,
                    &Block::SNOW,
                );
                if self.fire_block_event(&top_pos, top_block, event).is_some() {
                    self.set_block_state_if(&top_pos, new_state_id, BlockFlags::NOTIFY_ALL, |id| {
                        id == top_state_id
                    });
                }
            }
        }

        let below_biome = self.get_biome(&below_pos);
        if below_biome.weather.has_precipitation() {
            let is_rain = below_biome.weather.warm_enough_to_rain(
                below_pos.0.x,
                below_pos.0.y,
                below_pos.0.z,
                self.sea_level,
            );
            let (below_block, below_state_id) = self.get_block_and_state_id(&below_pos);
            if matches!(
                below_block.id,
                pumpkin_data::BlockId::CAULDRON
                    | pumpkin_data::BlockId::WATER_CAULDRON
                    | pumpkin_data::BlockId::POWDER_SNOW_CAULDRON
            ) {
                crate::block::blocks::cauldron::CauldronBlock::handle_precipitation(
                    self,
                    &below_pos,
                    below_block.id,
                    below_state_id,
                    is_rain,
                );
            }
        }
    }

    fn should_freeze_at(&self, biome: &pumpkin_data::biome::Biome, pos: &BlockPos) -> bool {
        if biome
            .weather
            .warm_enough_to_rain(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
        {
            return false;
        }
        let max_y = self.dimension.min_y + self.dimension.height;
        if pos.0.y < self.dimension.min_y || pos.0.y >= max_y {
            return false;
        }
        if self.get_block_light_level(pos).unwrap_or(0) >= 10 {
            return false;
        }
        if self.get_block_state_id(pos) != Block::WATER.default_state.id {
            return false;
        }
        let is_water = |neighbor: BlockPos| {
            !self.level.is_chunk_loaded(&neighbor.chunk_position())
                || pumpkin_data::tag::Taggable::has_tag(
                    self.get_fluid(&neighbor),
                    &pumpkin_data::tag::Fluid::MINECRAFT_WATER,
                )
        };
        !(is_water(pos.west())
            && is_water(pos.east())
            && is_water(pos.north())
            && is_water(pos.south()))
    }

    fn should_snow_at(&self, biome: &pumpkin_data::biome::Biome, pos: &BlockPos) -> bool {
        if !biome.weather.has_precipitation()
            || biome
                .weather
                .warm_enough_to_rain(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
        {
            return false;
        }
        let max_y = self.dimension.min_y + self.dimension.height;
        if pos.0.y < self.dimension.min_y || pos.0.y >= max_y {
            return false;
        }
        if self.get_block_light_level(pos).unwrap_or(0) >= 10 {
            return false;
        }
        let (block, state) = self.get_block_and_state(pos);
        (state.is_air() || block == &Block::SNOW)
            && crate::block::blocks::snow::can_place_at(self, pos)
    }

    pub(in crate::world) fn tick_thunder(self: &Arc<Self>, chunk_pos: Vector2<i32>) {
        let rand_value = rng().random::<i32>() >> 2;
        let random_pos = BlockPos(Vector3::new(
            (chunk_pos.x << 4) + (rand_value & 15),
            (rand_value >> 16) & 15,
            (chunk_pos.y << 4) + ((rand_value >> 8) & 15),
        ));
        let pos = self.find_lightning_target_around(random_pos);
        if !self.is_raining_at(&pos) {
            return;
        }
        let difficulty = crate::entity::mob::equipment::RegionalDifficulty::at(self, pos.to_f64());
        let is_trap = self.level_info.load().game_rules.spawn_mobs
            && rng().random::<f64>() < f64::from(difficulty.effective_difficulty) * 0.01
            && !pumpkin_data::tag::Taggable::has_tag(
                self.get_block(&pos.down()),
                &pumpkin_data::tag::Block::MINECRAFT_LIGHTNING_RODS,
            );
        if is_trap {
            let horse = crate::entity::r#type::from_type(
                &EntityType::SKELETON_HORSE,
                Vector3::new(f64::from(pos.0.x), f64::from(pos.0.y), f64::from(pos.0.z)),
                self,
                uuid::Uuid::new_v4(),
            );
            if let Some(skeleton_horse) =
                horse
                    .cast_any()
                    .downcast_ref::<crate::entity::passive::skeleton_horse::SkeletonHorseEntity>()
            {
                skeleton_horse.set_trap(true);
                crate::entity::ageable::AgeableMob::set_age(skeleton_horse, 0);
            }
            self.spawn_entity(horse);
        }
        let bolt = crate::entity::r#type::from_type(
            &EntityType::LIGHTNING_BOLT,
            pos.to_f64().add_raw(0.5, 0.0, 0.5),
            self,
            uuid::Uuid::new_v4(),
        );
        if let Some(lightning) = bolt
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
        {
            lightning.set_visual_only(is_trap);
        }
        self.spawn_entity(bolt);
    }

    fn find_lightning_target_around(&self, pos: BlockPos) -> BlockPos {
        let mut center = BlockPos(Vector3::new(
            pos.0.x,
            self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1,
            pos.0.z,
        ));
        if let Some(rod) = self.find_lightning_rod(center) {
            return rod;
        }
        let max_y = self.dimension.min_y + self.dimension.height - 1;
        let search = BoundingBox::new(
            Vector3::new(
                f64::from(center.0.x),
                f64::from(center.0.y),
                f64::from(center.0.z),
            ),
            Vector3::new(
                f64::from(center.0.x + 1),
                f64::from(max_y + 2),
                f64::from(center.0.z + 1),
            ),
        )
        .expand(3.0, 3.0, 3.0);
        let mut targets: Vec<BlockPos> = self
            .get_entities_at_box(&search)
            .iter()
            .filter_map(|entity| entity.get_living_entity().map(|_| entity.get_entity()))
            .chain(
                self.get_players_at_box(&search)
                    .iter()
                    .map(|player| &player.living_entity.entity),
            )
            .filter(|entity| entity.is_alive() && self.can_see_sky(&entity.block_pos.load()))
            .map(|entity| entity.block_pos.load())
            .collect();
        if !targets.is_empty() {
            return targets.swap_remove(rng().random_range(0..targets.len()));
        }
        if center.0.y == self.dimension.min_y - 1 {
            center = center.up_height(2);
        }
        center
    }

    fn find_lightning_rod(&self, center: BlockPos) -> Option<BlockPos> {
        let (rod, _) = self
            .portal_poi
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .find_closest_where(center, LIGHTNING_ROD_SEARCH_RADIUS, |poi_type, rod_pos| {
                PoiType::from_name(poi_type) == Some(PoiType::LightningRod)
                    && rod_pos.squared_distance(&center)
                        <= LIGHTNING_ROD_SEARCH_RADIUS * LIGHTNING_ROD_SEARCH_RADIUS
                    && rod_pos.0.y
                        == self.get_heightmap_height(WorldSurface, rod_pos.0.x, rod_pos.0.z)
            })?;
        Some(rod.up())
    }

    pub fn is_raining(&self) -> bool {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .raining
    }

    pub fn is_raining_at(&self, pos: &BlockPos) -> bool {
        if !self.is_raining() {
            return false;
        }
        if self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1 > pos.0.y {
            return false;
        }
        self.can_see_sky(pos)
            && self
                .get_biome(pos)
                .weather
                .is_rain_at(pos.0.x, pos.0.y, pos.0.z, self.sea_level)
    }

    pub fn has_precipitation_at(&self, pos: &BlockPos) -> bool {
        if !self.is_raining() {
            return false;
        }
        if self.get_heightmap_height(MotionBlocking, pos.0.x, pos.0.z) + 1 > pos.0.y {
            return false;
        }
        self.can_see_sky(pos) && self.get_biome(pos).weather.has_precipitation()
    }

    /// Block check matches vanilla `ServerGamePacketListenerImpl.noBlocksAround` (inflated by
    /// `0.0625`, expanded `0.55` downward). The entity scan below the subject's feet stands in
    /// for vanilla's server-side `verticalCollisionBelow` on collidable entities (boats, shulkers,
    /// happy ghasts).
    #[must_use]
    pub fn no_blocks_around(&self, subject: &dyn EntityBase, bb: BoundingBox) -> bool {
        let inflated = bb.expand_all(0.0625);
        let check_box = BoundingBox::new(
            Vector3::new(inflated.min.x, inflated.min.y - 0.55, inflated.min.z),
            inflated.max,
        );
        let min = BlockPos::floored_v(check_box.min);
        let max = BlockPos::floored_v(check_box.max);
        if !self.has_chunks_at(min.0.x, min.0.z, max.0.x, max.0.z) {
            return false;
        }
        for pos in BlockPos::iterate(min, max) {
            if !self.get_block_state(&pos).is_air() {
                return false;
            }
        }
        let support_top = bb.min.y + 0.0625;
        let support_box = BoundingBox::new(
            Vector3::new(bb.min.x, check_box.min.y, bb.min.z),
            Vector3::new(bb.max.x, support_top, bb.max.z),
        );
        let subject_id = subject.get_entity().entity_id;
        for other in self.entity_index.query(&self.entities.load(), support_box) {
            if other.get_entity().entity_id != subject_id && other.is_collidable(Some(subject)) {
                let other_bb = other.get_entity().bounding_box.load();
                if other_bb.max.y <= support_top && other_bb.intersects(&support_box) {
                    return false;
                }
            }
        }
        true
    }

    pub fn set_raining(&self, raining: bool) {
        if let Some(server) = self.server.upgrade() {
            let world_arc = server.get_world_from_dimension(&self.dimension);
            let mut event =
                crate::plugin::api::events::world::weather_change::WeatherChangeEvent::new(
                    world_arc, raining,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let result = self.update_weather(|weather| {
            (
                (),
                if weather.raining == raining {
                    None
                } else {
                    let thunder = weather.thundering;
                    weather.set_weather_parameters(0, 0, raining, thunder)
                },
            )
        });
        match result {
            Ok(()) => {}
            Err(err) => warn!(
                "Failed to change rain in world {}: {err}",
                self.get_world_name()
            ),
        }
    }

    pub fn is_thundering(&self) -> bool {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .thundering
    }

    pub(in crate::world) fn can_have_weather(&self) -> bool {
        self.dimension.has_skylight
            && !self.dimension.has_ceiling
            && self.dimension != Dimension::THE_END
    }

    /// Thunder only counts while it rains, in a dimension that has weather.
    pub fn is_thunderstorm(&self) -> bool {
        self.can_have_weather() && self.is_raining() && self.is_thundering()
    }

    pub fn set_thundering(&self, thundering: bool) {
        if let Some(server) = self.server.upgrade() {
            let world_arc = server.get_world_from_dimension(&self.dimension);
            let mut event =
                crate::plugin::api::events::world::weather_change::ThunderChangeEvent::new(
                    world_arc, thundering,
                );
            event = server.plugin_manager.fire_blocking(&server, event);
            if event.cancelled {
                return;
            }
        }
        let result = self.update_weather(|weather| {
            (
                (),
                if weather.thundering == thundering {
                    None
                } else {
                    let raining = weather.raining;
                    weather.set_weather_parameters(0, 0, raining, thundering)
                },
            )
        });
        match result {
            Ok(()) => {}
            Err(err) => warn!(
                "Failed to change thunder in world {}: {err}",
                self.get_world_name()
            ),
        }
    }

    pub fn strike_lightning(self: &Arc<Self>, pos: Vector3<f64>, effect_only: bool) {
        use pumpkin_data::entity::EntityType;
        use uuid::Uuid;
        let server_ref = self.server.upgrade();
        if let Some(server_ref) = server_ref {
            let mut event =
                crate::plugin::api::events::world::lightning_strike::LightningStrikeEvent::new(
                    pos,
                    effect_only,
                );
            event = server_ref.plugin_manager.fire_blocking(&server_ref, event);
            if event.cancelled {
                return;
            }
        }

        let lightning = crate::entity::r#type::from_type(
            &EntityType::LIGHTNING_BOLT,
            pos,
            self,
            Uuid::new_v4(),
        );

        if let Some(bolt) = lightning
            .cast_any()
            .downcast_ref::<crate::entity::lightning::LightningBoltEntity>()
        {
            bolt.set_visual_only(effect_only);
        }

        self.spawn_entity(lightning);
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::game_rules::{GameRule, GameRuleValue};

    use super::Weather;
    use crate::{
        entity::ai::test_support::{java_sound_recipient, server, world},
        plugin::{
            BoxFuture, EventRwHandler, api::events::EventPriority, server::packet::PacketSentEvent,
        },
        server::Server,
    };
    use pumpkin_data::{dimension::Dimension, packet::clientbound::play::GAME_EVENT};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    struct ChangeTimeOnWeatherPacket {
        called: AtomicBool,
        weather_locked: AtomicBool,
        completed: tokio::sync::Notify,
    }

    impl EventRwHandler<PacketSentEvent> for ChangeTimeOnWeatherPacket {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id != GAME_EVENT.0 {
                    return;
                }
                let world = event.player.world();
                if world.weather.try_lock().is_err() {
                    self.weather_locked.store(true, Ordering::Relaxed);
                    return;
                }
                world.set_time_of_day(6000);
                self.called.store(true, Ordering::Relaxed);
                self.completed.notify_one();
            })
        }
    }

    #[tokio::test]
    async fn weather_changes_during_broadcast_are_sent_in_order() {
        let folder = tempfile::tempdir().unwrap();
        let world = world(&folder);
        let mut states = Vec::new();
        world
            .update_weather_with(
                |weather| ((), weather.set_weather_parameters(0, 100, true, false)),
                |packet| {
                    let raining = world
                        .weather
                        .try_lock()
                        .expect("weather lock held while sending a packet")
                        .raining;
                    states.push((raining, packet.event));
                    if raining {
                        world
                            .update_weather_with(
                                |weather| ((), weather.reset_weather_cycle()),
                                |_| panic!("clear weather was sent before the rain packet"),
                            )
                            .unwrap();
                    }
                },
            )
            .unwrap();
        assert_eq!(
            states,
            [
                (true, super::GameEvent::BeginRaining as u8),
                (false, super::GameEvent::EndRaining as u8),
            ]
        );
        world.level.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn weather_packet_callbacks_can_change_world_state()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (_player, _peer) = java_sound_recipient(&server, &world, "WeatherTest")?;
        world.set_raining(true);
        let listener = Arc::new(ChangeTimeOnWeatherPacket {
            called: AtomicBool::new(false),
            weather_locked: AtomicBool::new(false),
            completed: tokio::sync::Notify::new(),
        });
        server
            .plugin_manager
            .register_blocking(listener.clone(), EventPriority::Normal, None);
        world.tick_environment();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            listener.completed.notified(),
        )
        .await?;
        assert!(!listener.weather_locked.load(Ordering::Relaxed));
        assert!(listener.called.load(Ordering::Relaxed));
        assert_eq!(world.get_time_of_day(), 6000);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn countdowns_follow_advance_weather_rule() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mut weather = Weather::new();
        weather.set_weather_parameters(0, 2, true, true);

        world.set_game_rule(&GameRule::AdvanceWeather, GameRuleValue::Bool(false));
        weather.tick_weather(&world);
        assert_eq!((weather.rain_time, weather.thunder_time), (2, 2));
        assert!(weather.rain_level > 0.0 && weather.thunder_level > 0.0);

        world.set_game_rule(&GameRule::AdvanceWeather, GameRuleValue::Bool(true));
        weather.tick_weather(&world);
        assert_eq!((weather.rain_time, weather.thunder_time), (1, 1));
        weather.tick_weather(&world);
        assert!(!weather.raining && !weather.thundering);

        world.level.shutdown().await;
        Ok(())
    }
}
