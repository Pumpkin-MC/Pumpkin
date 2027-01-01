use pumpkin_data::dimension::Dimension;
use pumpkin_protocol::{bedrock::client::set_time::CSetTime, java::client::play::CUpdateTime};

use pumpkin_world::world_info::LevelData;

use crate::server::Server;
use crate::world::World;

#[derive(Clone, Debug, PartialEq)]
pub struct ClockInstance {
    pub total_ticks: i64,
    pub partial_tick: f32,
    pub rate: f32,
    pub paused: bool,
}

impl Default for ClockInstance {
    fn default() -> Self {
        Self::new()
    }
}

impl ClockInstance {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            total_ticks: 0,
            partial_tick: 0.0,
            rate: 1.0,
            paused: false,
        }
    }

    pub const fn load_from(
        &mut self,
        total_ticks: i64,
        partial_tick: f32,
        rate: f32,
        paused: bool,
    ) {
        self.total_ticks = total_ticks;
        self.partial_tick = partial_tick;
        self.rate = rate;
        self.paused = paused;
    }

    pub fn tick(&mut self) {
        if !self.paused {
            self.partial_tick += self.rate;
            let full_ticks = self.partial_tick.floor() as i32;
            self.partial_tick -= full_ticks as f32;
            self.total_ticks += full_ticks as i64;
        }
    }

    pub const fn set_total_ticks(&mut self, total_ticks: i64) {
        self.total_ticks = total_ticks;
        self.partial_tick = 0.0;
    }

    pub fn add_ticks(&mut self, ticks: i64) {
        self.total_ticks = (self.total_ticks + ticks).max(0);
    }

    pub const fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub const fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
    }

    #[must_use]
    pub const fn pack_network_state(&self, advance_time: bool) -> (i64, f32, f32) {
        let paused = self.paused || !advance_time;
        let rate = if paused { 0.0 } else { self.rate };
        (self.total_ticks, self.partial_tick, rate)
    }
}

#[derive(Clone, Debug)]
pub struct LevelTime {
    pub time_of_day: i64,
    pub world_age: i64,
    pub partial_tick: f32,
    pub rate: f32,
    pub paused: bool,
}

impl Default for LevelTime {
    fn default() -> Self {
        Self::new()
    }
}

impl LevelTime {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            time_of_day: 0,
            world_age: 0,
            partial_tick: 0.0,
            rate: 1.0,
            paused: false,
        }
    }

    #[must_use]
    pub fn for_dimension(dimension: &Dimension, level_data: &LevelData) -> Self {
        let mut level_time = Self::new();
        let time_of_day = if *dimension == Dimension::OVERWORLD {
            level_data.day_time
        } else {
            level_time.time_of_day
        };
        level_time.load_from(time_of_day, level_data.time);
        level_time
    }

    pub const fn load_from(&mut self, time_of_day: i64, world_age: i64) {
        self.time_of_day = time_of_day;
        self.world_age = world_age;
    }

    /// Vanilla `ServerLevel.tickTime`. Callers that emit periodic `CUpdateTime`
    /// (`forceGameTimeSynchronization`) must do so before this increment.
    pub fn tick(&mut self, advance_time: bool) {
        self.world_age = self.world_age.saturating_add(1);
        if advance_time && !self.paused {
            self.partial_tick += self.rate;
            let full_ticks = self.partial_tick.floor() as i32;
            self.partial_tick -= full_ticks as f32;
            self.time_of_day += full_ticks as i64;
        }
    }

    pub fn send_time(&self, world: &World) {
        let advance_time = {
            let lock = world.level_info.load();
            lock.game_rules.advance_time
        };

        let (total_ticks, partial_tick, rate) = self.pack_network_state(advance_time);

        world.broadcast_editioned(
            &CUpdateTime::new_clock(self.world_age, 0, total_ticks, partial_tick, rate),
            &CSetTime::new(self.time_of_day as _), // TODO do we need to tell bedrock that time is frozen?
        );
    }

    /// Vanilla `ClientboundSetTimePacket(overworld.getGameTime(), Map.of())`.
    /// Clock entries would rewind `clockManager` and can freeze client
    /// `getGameTime()` across two piston animation ticks.
    ///
    /// Vanilla `PlayerList.broadcastAll`: every player, not only this world's.
    /// Per-player serialize is intentional; version grouping is world-scoped
    /// `broadcast_editioned`.
    /// `CUpdateTime.game_time` is global, Bedrock's `CSetTime` is a day time:
    /// the overworld's would snap a Nether or End client back to it. Runs before
    /// any world ticks, so every `time_of_day` read here is this tick's.
    // TODO: multiversion plugin: < 26.1 reads day time from this packet; fill it from the
    // client's last clock update instead of the empty list's day 0.
    pub fn send_game_time_sync(&self, server: &crate::server::Server) {
        let java = CUpdateTime {
            game_time: self.world_age,
            clock_updates: Vec::new(),
        };
        for world in server.worlds.load().iter() {
            let time_of_day = world.get_time_of_day();
            for player in world.players.load().iter() {
                let bedrock = CSetTime::new(player.client_time_of_day(time_of_day) as _);
                player.client.try_enqueue_packet_editioned(&java, &bedrock);
            }
        }
    }

    pub fn add_time(&mut self, time: i64) {
        self.time_of_day = (self.time_of_day + time).max(0);
    }

    pub const fn set_time(&mut self, time: i64) {
        self.time_of_day = time;
        self.partial_tick = 0.0;
    }

    pub const fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub const fn set_rate(&mut self, rate: f32) {
        self.rate = rate;
    }

    #[must_use]
    pub const fn pack_network_state(&self, advance_time: bool) -> (i64, f32, f32) {
        let paused = self.paused || !advance_time;
        let rate = if paused { 0.0 } else { self.rate };
        (self.time_of_day, self.partial_tick, rate)
    }

    #[must_use]
    pub const fn query_daytime(&self) -> i64 {
        self.time_of_day % 24000
    }

    #[must_use]
    pub const fn query_gametime(&self) -> i64 {
        self.world_age
    }

    #[must_use]
    pub const fn query_day(&self) -> i64 {
        self.time_of_day / 24000
    }

    #[must_use]
    pub const fn is_night(&self) -> bool {
        (self.time_of_day % 24000) >= 12000 && (self.time_of_day % 24000) <= 23999
    }
}

impl World {
    pub fn get_world_age(&self) -> i64 {
        self.level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .world_age
    }

    /// Vanilla `MinecraftServer.forceGameTimeSynchronization`.
    ///
    /// Broadcasts current overworld `getGameTime()` with an empty clock map.
    /// Must run before [`crate::world::time::LevelTime::tick`]: the client
    /// already advanced to this number in `ClientLevel.tickTime()`. Sending the
    /// post-increment value, or a clock snapshot, makes `getGameTime()` hold
    /// for two client ticks, so `Entity.limitPistonMovement` does not reset
    /// `pistonDeltas` and clips the second honey/piston step at ±0.51.
    pub fn force_game_time_synchronization(&self, server: &Server) {
        let level_time = self
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        level_time.send_game_time_sync(server);
    }

    pub fn get_time_of_day(&self) -> i64 {
        self.level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .time_of_day
    }

    pub fn set_time_of_day(&self, time: i64) -> Result<(), String> {
        self.update_clock(|clock| clock.set_time(time))
    }

    pub fn set_world_age(&self, age: i64) -> Result<(), String> {
        self.update_clock(|clock| clock.world_age = age.max(0))
    }

    pub(crate) fn update_clock<T>(
        &self,
        change: impl FnOnce(&mut LevelTime) -> T,
    ) -> Result<T, String> {
        self.update_clock_with(change, |clock| clock.send_time(self))
    }

    fn update_clock_with<T>(
        &self,
        change: impl FnOnce(&mut LevelTime) -> T,
        send: impl FnMut(&LevelTime),
    ) -> Result<T, String> {
        let (value, send_pending) = self.level.coordinate_world_sync(|| {
            let mut clock = self
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let value = change(&mut clock);
            (value, self.clock_packet_queue.enqueue([clock.clone()]))
        })?;
        if send_pending {
            self.clock_packet_queue.drain(send);
        }
        Ok(value)
    }
}

struct CubicCurve {
    a: f32,
    b: f32,
    c: f32,
}

impl CubicCurve {
    fn new(v1: f32, v2: f32) -> Self {
        Self {
            a: 3.0 * v1 - 3.0 * v2 + 1.0,
            b: -6.0 * v1 + 3.0 * v2,
            c: 3.0 * v1,
        }
    }

    fn sample(&self, t: f32) -> f32 {
        ((self.a * t + self.b) * t + self.c) * t
    }

    fn sample_gradient(&self, t: f32) -> f32 {
        (3.0 * self.a * t + 2.0 * self.b) * t + self.c
    }
}

/// Calculates the celestial (sun) angle fraction in `[0.0, 1.0]`.
/// Matches vanilla 26.2 `EnvironmentAttributes.SUN_ANGLE` easing with `symmetricCubicBezier(0.362, 0.241)`.
#[must_use]
pub fn calculate_celestial_angle(time_of_day: i64) -> f32 {
    let ticks = time_of_day.rem_euclid(24000);
    let alpha = if ticks < 6000 {
        (ticks + 18000) as f32 / 24000.0
    } else {
        (ticks - 6000) as f32 / 24000.0
    };

    let x_curve = CubicCurve::new(0.362, 0.638);
    let y_curve = CubicCurve::new(0.241, 0.759);

    let mut t = alpha;
    let mut solved = false;
    for _ in 0..4 {
        let error = x_curve.sample(t) - alpha;
        if error.abs() < 1e-5 {
            solved = true;
            break;
        }
        let gradient = x_curve.sample_gradient(t);
        if gradient < 1e-5 {
            break;
        }
        t -= (error / gradient).clamp(-0.25, 0.25);
    }

    if !solved {
        let mut t0 = 0.0f32;
        let mut t1 = 1.0f32;
        for _ in 0..64 {
            if t0 >= t1 {
                break;
            }
            let error = x_curve.sample(t) - alpha;
            if error.abs() < 1e-5 {
                break;
            }
            if error < 0.0 {
                t0 = t;
            } else {
                t1 = t;
            }
            t = f32::midpoint(t1, t0);
        }
    }

    y_curve.sample(t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::time::ClockInstance;

    #[tokio::test]
    async fn a_packet_callback_cannot_overtake_the_clock_change_that_triggered_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let mut sent = Vec::new();
        world.update_clock_with(
            |clock| clock.set_time(1000),
            |clock| {
                if clock.time_of_day == 1000 {
                    world.set_time_of_day(2000).unwrap();
                }
                sent.push(clock.time_of_day);
            },
        )?;
        assert_eq!(sent, [1000, 2000]);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn setting_time_after_shutdown_reports_the_rejection()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        world.set_time_of_day(1000)?;
        world.level.shutdown().await;
        assert!(world.set_time_of_day(2000).is_err());
        assert_eq!(world.get_time_of_day(), 1000);
        Ok(())
    }

    #[test]
    fn clock_instance_ticking() {
        let mut clock = ClockInstance::new();
        assert_eq!(clock.total_ticks, 0);
        assert_eq!(clock.partial_tick, 0.0);
        assert_eq!(clock.rate, 1.0);
        assert!(!clock.paused);

        // Standard tick at rate 1.0
        clock.tick();
        assert_eq!(clock.total_ticks, 1);
        assert_eq!(clock.partial_tick, 0.0);

        // Half rate tick
        clock.set_rate(0.5);
        clock.tick();
        assert_eq!(clock.total_ticks, 1);
        assert_eq!(clock.partial_tick, 0.5);
        clock.tick();
        assert_eq!(clock.total_ticks, 2);
        assert_eq!(clock.partial_tick, 0.0);

        // Double rate tick
        clock.set_rate(2.0);
        clock.tick();
        assert_eq!(clock.total_ticks, 4);
        assert_eq!(clock.partial_tick, 0.0);

        // Paused clock
        clock.set_paused(true);
        clock.tick();
        assert_eq!(clock.total_ticks, 4);
    }

    #[tokio::test]
    async fn saved_game_time_survives_a_daylight_change() -> Result<(), Box<dyn std::error::Error>>
    {
        use pumpkin_world::world_info::{WorldInfoReader, anvil::AnvilLevelInfo};

        let folder = tempfile::tempdir()?;
        let server = crate::entity::ai::test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let game_time = {
            let mut clock = world
                .level_time
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            clock.load_from(6000, 4_000_000_000);
            clock.tick(false);
            clock.set_time(18_000);
            clock.query_gametime()
        };
        server.save_world_info()?;
        let saved = AnvilLevelInfo.read_world_info(&server.basic_config.get_world_path())?;
        let overworld = LevelTime::for_dimension(&Dimension::OVERWORLD, &saved);
        let nether = LevelTime::for_dimension(&Dimension::THE_NETHER, &saved);
        assert_eq!(overworld.time_of_day, 18_000);
        assert_eq!(overworld.world_age, game_time);
        assert_eq!(nether.world_age, overworld.world_age);
        assert_eq!(nether.time_of_day, 0);
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn level_time_set_and_add() {
        let mut time = LevelTime::new();
        time.set_time(1000);
        assert_eq!(time.time_of_day, 1000);
        assert_eq!(time.partial_tick, 0.0);

        time.add_time(500);
        assert_eq!(time.time_of_day, 1500);

        time.add_time(-2000);
        assert_eq!(time.time_of_day, 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn send_world_info_sends_the_world_clock() -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support::{
            java_sound_recipient, server, wait_for_java_packets,
        };
        use pumpkin_data::{
            game_rules::{GameRule, GameRuleValue},
            packet::clientbound::play::SET_TIME,
        };
        use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;

        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        assert!(world.set_game_rule(&GameRule::AdvanceTime, GameRuleValue::Bool(false)));
        let (player, mut peer) = java_sound_recipient(&server, &world, "ClockTest")?;
        // Skip the join packets.
        wait_for_java_packets(&player, &mut peer).await?;

        world.send_world_info(&player);

        let mut decoder = TCPNetworkDecoder::new(&mut peer);
        let clock = tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == SET_TIME.0 {
                    return Ok::<_, Box<dyn std::error::Error>>(packet.payload);
                }
            }
        })
        .await??;
        // The clock rate is the last field: 0 while time is frozen.
        assert_eq!(clock[clock.len() - 4..], 0f32.to_be_bytes());
        server.shutdown().await;
        Ok(())
    }
}
