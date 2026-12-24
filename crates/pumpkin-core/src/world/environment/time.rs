use pumpkin_data::dimension::Dimension;
use pumpkin_protocol::{bedrock::client::set_time::CSetTime, java::client::play::CUpdateTime};

use pumpkin_world::world_info::LevelData;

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
        if *dimension == Dimension::OVERWORLD {
            level_time.load_from(level_data.day_time, 0);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::time::ClockInstance;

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
