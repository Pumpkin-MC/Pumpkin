use super::World;
use pumpkin_protocol::java::client::play::{CGameEvent, GameEvent};
use rand::RngExt;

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
pub(super) struct WeatherPacketQueue {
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

    pub(super) fn should_advance_cycle(&self, world: &World) -> bool {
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
