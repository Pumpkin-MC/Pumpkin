use super::{
    World,
    weather_profile::{ClientEffect, PhaseTiming, WeatherCycle, WeatherProfile},
};
use crate::entity::player::Player;
use crate::net::ClientPlatform;
use crate::plugin::api::events::world::weather_change::{
    ThunderChangeEvent, WeatherCause, WeatherChangeEvent, WeatherPhaseChangeEvent,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_protocol::bedrock::client::level_event::{CLevelEvent, LevelEvent};
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::{CGameEvent, GameEvent};
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::level::{Level, canonical_dimension_folder};
use pumpkin_world::world_info::{
    LevelData, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldInfoError,
    data_files::{SavedWeatherPhase, WeatherData as WeatherFile, write_weather},
};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, MutexGuard};
use tracing::error;

const WEATHER_TRANSITION_SPEED: f32 = 0.01;

/// Rain level above which a world counts as raining.
const RAINING_LEVEL: f32 = 0.2;
/// Thunder level above which a world counts as thundering.
const THUNDERING_LEVEL: f32 = 0.9;

/// Vanilla `Level.canHaveWeather`.
#[must_use]
pub fn can_have_weather(dimension: &Dimension) -> bool {
    dimension.has_skylight
        && !dimension.has_ceiling
        && dimension.minecraft_name != Dimension::THE_END.minecraft_name
}

/// A custom phase's running state.
#[derive(Clone, Copy, Default)]
pub struct PhaseState {
    pub time: i32,
    pub active: bool,
}

/// A weather cycle (vanilla `WeatherData`), plus the custom phases of its profile.
#[derive(Clone, Default)]
pub struct WeatherData {
    pub clear_weather_time: i32,
    pub raining: bool,
    pub rain_time: i32,
    pub thundering: bool,
    pub thunder_time: i32,
    pub profile: Arc<WeatherProfile>,
    /// The state of each of `profile.phases`.
    pub phases: Vec<PhaseState>,
    writes: Writes,
}

/// When parts of a cycle were last written, so a cancelled change keeps what event
/// handlers set while it was being dispatched.
#[derive(Clone, Copy, Default)]
struct Writes {
    last: u64,
    /// The whole cycle, written by a weather change.
    all: u64,
    clear: u64,
    rain: u64,
    thunder: u64,
    phases: u64,
}

impl Writes {
    const fn next(&mut self) -> u64 {
        self.last += 1;
        self.last
    }
}

/// The weather a world is loaded with.
#[derive(Default)]
pub struct WeatherSetup {
    pub data: SharedWeatherData,
    pub cycle: WeatherCycle,
    /// Overrides whether the world has weather; the dimension decides if unset.
    pub enabled: Option<bool>,
}

impl WeatherSetup {
    /// Whether a world of this dimension has weather, and the levels it starts with.
    pub(super) fn prepare(&self, dimension: &Dimension) -> (bool, Weather) {
        let enabled = self.enabled.unwrap_or_else(|| can_have_weather(dimension));
        let weather = if enabled {
            Weather::prepared(
                &self
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        } else {
            Weather::default()
        };
        (enabled, weather)
    }
}

pub type SharedWeatherData = Arc<Mutex<WeatherData>>;

impl WeatherData {
    #[must_use]
    pub fn from_level_data(data: &LevelData) -> Self {
        Self {
            clear_weather_time: data.clear_weather_time,
            raining: data.raining,
            rain_time: data.rain_time,
            thundering: data.thundering,
            thunder_time: data.thunder_time,
            ..Self::default()
        }
    }

    /// Switches to another profile; custom phases start inactive.
    #[must_use]
    pub fn with_profile(mut self, profile: Arc<WeatherProfile>) -> Self {
        self.phases = vec![PhaseState::default(); profile.phases.len()];
        self.profile = profile;
        self
    }

    /// Sets the ticks left until the clear sky ends, the rain flips or the thunder flips.
    pub fn set_durations(&mut self, clear: Option<i32>, rain: Option<i32>, thunder: Option<i32>) {
        let stamp = self.writes.next();
        if let Some(clear) = clear {
            self.clear_weather_time = clear.max(0);
            self.writes.clear = stamp;
        }
        if let Some(rain) = rain {
            self.rain_time = rain.max(0);
            self.writes.rain = stamp;
        }
        if let Some(thunder) = thunder {
            self.thunder_time = thunder.max(0);
            self.writes.thunder = stamp;
        }
    }

    /// Copies the weather into `data`, for the world to be saved with it.
    pub fn store_in(&self, data: &mut LevelData) {
        data.weather_phases = self.saved_phases();
        data.clear_weather_time = self.clear_weather_time;
        data.raining = self.raining;
        data.rain_time = self.rain_time;
        data.thundering = self.thundering;
        data.thunder_time = self.thunder_time;
    }

    /// Vanilla `MinecraftServer.setWeatherParameters`.
    pub const fn set_weather_parameters(
        &mut self,
        clear_time: i32,
        rain_time: i32,
        raining: bool,
        thundering: bool,
    ) {
        self.clear_weather_time = clear_time;
        self.rain_time = rain_time;
        self.thunder_time = rain_time;
        self.raining = raining;
        self.thundering = thundering;
    }

    /// Vanilla `ServerLevel.resetWeatherCycle`; the clear time is kept.
    pub fn reset_weather_cycle(&mut self) {
        self.rain_time = 0;
        self.raining = false;
        self.thunder_time = 0;
        self.thundering = false;
        self.phases.fill(PhaseState::default());
    }

    /// Starts or ends a custom phase. Without `ticks` it lasts its profile's duration,
    /// or waits its delay when ended.
    pub fn set_phase(&mut self, id: &str, active: bool, ticks: Option<i32>) -> Result<(), String> {
        let index = self
            .profile
            .phases
            .iter()
            .position(|phase| phase.id == id)
            .ok_or_else(|| format!("unknown weather phase '{id}'"))?;
        let timing = self.profile.phases[index].timing();
        let range = if active {
            timing.duration
        } else {
            timing.delay
        };
        self.phases[index] = PhaseState {
            time: ticks.map_or_else(|| range.sample(&mut rand::rng()), |ticks| ticks.max(0)),
            active,
        };
        Ok(())
    }

    /// What clients should see: the cycle's rain and storm, plus any active phase's effect.
    #[must_use]
    pub fn effective(&self) -> (bool, bool) {
        let (mut raining, mut thundering) = (self.raining, self.thundering);
        for (phase, state) in self.profile.phases.iter().zip(&self.phases) {
            if !state.active {
                continue;
            }
            match phase.client_effect {
                ClientEffect::None => {}
                ClientEffect::Rain => raining = true,
                ClientEffect::Thunder => {
                    raining = true;
                    thundering = true;
                }
            }
        }
        (raining, thundering)
    }

    /// The cycle as its `weather.dat` holds it.
    #[must_use]
    pub fn to_file(&self) -> WeatherFile {
        WeatherFile {
            clear_weather_time: self.clear_weather_time,
            raining: self.raining,
            rain_time: self.rain_time,
            thundering: self.thundering,
            thunder_time: self.thunder_time,
            data_version: MAXIMUM_SUPPORTED_WORLD_DATA_VERSION,
            custom_phases: self.saved_phases(),
        }
    }

    fn saved_phases(&self) -> Vec<SavedWeatherPhase> {
        self.profile
            .phases
            .iter()
            .zip(&self.phases)
            .map(|(phase, state)| SavedWeatherPhase {
                id: phase.id.clone(),
                time: state.time,
                active: state.active,
            })
            .collect()
    }

    /// Takes the saved state of the phases the profile still has.
    pub fn restore_phases(&mut self, saved: &[SavedWeatherPhase]) {
        for (phase, state) in self.profile.phases.iter().zip(&mut self.phases) {
            if let Some(saved) = saved.iter().find(|saved| saved.id == phase.id) {
                *state = PhaseState {
                    time: saved.time.max(0),
                    active: saved.active,
                };
            }
        }
    }

    /// A cycle read back from a `weather.dat`.
    #[must_use]
    pub fn from_file(file: &WeatherFile) -> Self {
        Self {
            clear_weather_time: file.clear_weather_time,
            raining: file.raining,
            rain_time: file.rain_time,
            thundering: file.thundering,
            thunder_time: file.thunder_time,
            ..Self::default()
        }
    }

    /// One tick of the cycle (vanilla `ServerLevel.advanceWeatherCycle`).
    pub fn advance_weather_cycle(&mut self) {
        let mut rng = rand::rng();
        if self.clear_weather_time > 0 {
            self.clear_weather_time -= 1;
            self.thunder_time = i32::from(!self.thundering);
            self.rain_time = i32::from(!self.raining);
            self.thundering = false;
            self.raining = false;
        } else {
            Self::advance_phase(
                &mut self.thunder_time,
                &mut self.thundering,
                self.profile.thunder,
                &mut rng,
            );
            Self::advance_phase(
                &mut self.rain_time,
                &mut self.raining,
                self.profile.rain,
                &mut rng,
            );
        }

        for (phase, state) in self.profile.phases.iter().zip(&mut self.phases) {
            Self::advance_phase(&mut state.time, &mut state.active, phase.timing(), &mut rng);
        }
    }

    /// Counts a timer down and flips the state when it runs out; an expired timer is re-rolled.
    fn advance_phase(
        time: &mut i32,
        active: &mut bool,
        timing: PhaseTiming,
        rng: &mut impl rand::Rng,
    ) {
        if *time > 0 {
            *time -= 1;
            if *time == 0 {
                *active = !*active;
            }
        } else if *active {
            *time = timing.duration.sample(rng);
        } else {
            *time = timing.delay.sample(rng);
        }
    }
}

/// A snapshot of a world's weather.
pub struct WeatherState {
    pub clear_weather_time: i32,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub raining: bool,
    pub thundering: bool,
    pub rain_level: f32,
    pub thunder_level: f32,
    /// The custom phases, by id.
    pub phases: Vec<(String, PhaseState)>,
}

/// Bedrock's intensity for a level from 0 to 1.
fn bedrock_intensity(level: f32) -> i32 {
    (level.clamp(0.0, 1.0) * 65535.0) as i32
}

/// A rain level as both editions send it.
fn rain_level_packets(level: f32) -> (CGameEvent, CLevelEvent) {
    let event = if level > 0.0 {
        LevelEvent::StartRaining
    } else {
        LevelEvent::StopRaining
    };
    (
        CGameEvent::new(GameEvent::RainLevelChange, level),
        weather_level_event(event, level),
    )
}

/// A thunder level as both editions send it.
fn thunder_level_packets(level: f32) -> (CGameEvent, CLevelEvent) {
    let event = if level > 0.0 {
        LevelEvent::StartThunderstorm
    } else {
        LevelEvent::StopThunderstorm
    };
    (
        CGameEvent::new(GameEvent::ThunderLevelChange, level),
        weather_level_event(event, level),
    )
}

fn weather_level_event(event: LevelEvent, level: f32) -> CLevelEvent {
    CLevelEvent {
        event_id: VarInt(event as i32),
        position: Vector3::new(0.0, 0.0, 0.0),
        data: VarInt(bedrock_intensity(level)),
    }
}

/// What a tick of a world's weather levels changed.
pub struct WeatherTick {
    pub rain_level: f32,
    pub thunder_level: f32,
    pub rain_changed: bool,
    pub thunder_changed: bool,
    pub raining_changed: bool,
}

/// A world's rain and thunder levels, which follow the shared [`WeatherData`].
#[derive(Clone, Copy, Default)]
pub struct Weather {
    pub rain_level: f32,
    pub old_rain_level: f32,
    pub thunder_level: f32,
    pub old_thunder_level: f32,
}

impl Weather {
    /// The levels a saved world resumes with (vanilla `prepareWeather`): a rain or
    /// storm already under way is at full strength.
    #[must_use]
    pub fn prepared(data: &WeatherData) -> Self {
        let (raining, thundering) = data.effective();
        let rain_level = if raining { 1.0 } else { 0.0 };
        let thunder_level = if raining && thundering { 1.0 } else { 0.0 };
        Self {
            rain_level,
            old_rain_level: rain_level,
            thunder_level,
            old_thunder_level: thunder_level,
        }
    }

    #[must_use]
    pub fn is_raining(&self) -> bool {
        self.rain_level > RAINING_LEVEL
    }

    /// Vanilla `Level.getThunderLevel`: thunder only counts as far as it rains.
    #[must_use]
    pub fn effective_thunder_level(&self) -> f32 {
        self.thunder_level * self.rain_level
    }

    #[must_use]
    pub fn is_thundering(&self) -> bool {
        self.effective_thunder_level() > THUNDERING_LEVEL
    }

    fn tick(&mut self, data: &WeatherData) -> WeatherTick {
        let was_raining = self.is_raining();
        self.old_rain_level = self.rain_level;
        self.old_thunder_level = self.thunder_level;

        let step = |level: f32, on: bool| {
            if on {
                (level + WEATHER_TRANSITION_SPEED).min(1.0)
            } else {
                (level - WEATHER_TRANSITION_SPEED).max(0.0)
            }
        };
        let (raining, thundering) = data.effective();
        self.rain_level = step(self.rain_level, raining);
        self.thunder_level = step(self.thunder_level, thundering);

        WeatherTick {
            rain_level: self.rain_level,
            thunder_level: self.thunder_level,
            rain_changed: self.old_rain_level != self.rain_level,
            thunder_changed: self.old_thunder_level != self.thunder_level,
            raining_changed: was_raining != self.is_raining(),
        }
    }
}

/// What changed in a weather cycle: rain, thunder or one custom phase.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flag {
    Rain,
    Thunder,
    Phase(usize),
}

/// The on/off states of a weather cycle, to see what a change flipped.
struct Flags {
    raining: bool,
    thundering: bool,
    phases: Vec<bool>,
    clear_weather_time: i32,
    rain_time: i32,
    thunder_time: i32,
    phase_times: Vec<i32>,
}

impl WeatherData {
    fn flags(&self) -> Flags {
        Flags {
            raining: self.raining,
            thundering: self.thundering,
            phases: self.phases.iter().map(|phase| phase.active).collect(),
            clear_weather_time: self.clear_weather_time,
            rain_time: self.rain_time,
            thunder_time: self.thunder_time,
            phase_times: self.phases.iter().map(|phase| phase.time).collect(),
        }
    }

    /// Marks what a change wrote. Only a flip counts as a write of the whole cycle, so a
    /// tick that just counted down does not stop a cancelled change from being put back.
    fn stamp_changes(&mut self, before: &Flags, mark: u64, flipped: bool) {
        if flipped {
            self.writes.all = mark;
            return;
        }
        if self.clear_weather_time != before.clear_weather_time {
            self.writes.clear = mark;
        }
        if self.rain_time != before.rain_time {
            self.writes.rain = mark;
        }
        if self.thunder_time != before.thunder_time {
            self.writes.thunder = mark;
        }
        if self
            .phases
            .iter()
            .map(|phase| phase.time)
            .ne(before.phase_times.iter().copied())
        {
            self.writes.phases = mark;
        }
    }

    fn flips_since(&self, before: &Flags) -> Vec<(Flag, bool)> {
        let mut flips = Vec::new();
        if self.raining != before.raining {
            flips.push((Flag::Rain, self.raining));
        }
        if self.thundering != before.thundering {
            flips.push((Flag::Thunder, self.thundering));
        }
        for (i, (phase, was)) in self.phases.iter().zip(&before.phases).enumerate() {
            if phase.active != *was {
                flips.push((Flag::Phase(i), phase.active));
            }
        }
        flips
    }

    /// Puts a flag back to how it was before a cancelled change. With `timer`, the
    /// countdown the change set for it is put back too. Anything written after `mark`
    /// is kept, and phases only while the profile is still `profile`.
    fn restore(
        &mut self,
        flag: Flag,
        before: &Flags,
        mark: u64,
        timer: bool,
        profile: &Arc<WeatherProfile>,
    ) {
        let writes = self.writes;
        let kept = |field: u64| writes.all.max(field) > mark;
        match flag {
            Flag::Rain => {
                if !kept(0) {
                    self.raining = before.raining;
                }
                if timer && !kept(writes.rain) {
                    self.rain_time = before.rain_time;
                }
            }
            Flag::Thunder => {
                if !kept(0) {
                    self.thundering = before.thundering;
                }
                if timer && !kept(writes.thunder) {
                    self.thunder_time = before.thunder_time;
                }
            }
            Flag::Phase(i) => {
                if kept(0) || !Arc::ptr_eq(&self.profile, profile) {
                    return;
                }
                if let (Some(phase), Some(&was)) = (self.phases.get_mut(i), before.phases.get(i)) {
                    phase.active = was;
                    if let (true, false, Some(&time)) =
                        (timer, kept(writes.phases), before.phase_times.get(i))
                    {
                        phase.time = time;
                    }
                }
            }
        }
    }

    /// Puts back every countdown a fully cancelled change set, unless written after `mark`.
    fn restore_timers(&mut self, before: &Flags, mark: u64, profile: &Arc<WeatherProfile>) {
        let writes = self.writes;
        let kept = |field: u64| writes.all.max(field) > mark;
        if !kept(writes.clear) {
            self.clear_weather_time = before.clear_weather_time;
        }
        if !kept(writes.rain) {
            self.rain_time = before.rain_time;
        }
        if !kept(writes.thunder) {
            self.thunder_time = before.thunder_time;
        }
        if !kept(writes.phases) && Arc::ptr_eq(&self.profile, profile) {
            for (phase, &time) in self.phases.iter_mut().zip(&before.phase_times) {
                phase.time = time;
            }
        }
    }
}

/// Held while a `weather.dat` is written. A save takes its snapshot only once it holds
/// the lock, so a slower save can never put an older state over a newer one. Weather
/// saves are small and rare, so all of them share it.
static WEATHER_SAVE: Mutex<()> = Mutex::new(());

pub fn lock_weather_save() -> MutexGuard<'static, ()> {
    WEATHER_SAVE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Writes the current state of `data` to `folder`'s `weather.dat`.
fn save_cycle(data: &Mutex<WeatherData>, folder: &Path) -> Result<(), WorldInfoError> {
    let _save = lock_weather_save();
    let file = data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .to_file();
    write_weather(folder, &file)
}

/// Whether a world has weather, and its `is_raining` and `is_thundering` as of the last
/// weather tick, so those are read without a lock.
pub struct WeatherFlags {
    pub(super) enabled: bool,
    pub(super) raining: AtomicBool,
    pub(super) thundering: AtomicBool,
}

impl WeatherFlags {
    pub(super) fn new(enabled: bool, weather: &Weather) -> Self {
        let flags = Self {
            enabled,
            raining: AtomicBool::new(false),
            thundering: AtomicBool::new(false),
        };
        flags.store(weather);
        flags
    }

    fn store(&self, weather: &Weather) {
        self.raining
            .store(self.enabled && weather.is_raining(), Relaxed);
        self.thundering
            .store(self.enabled && weather.is_thundering(), Relaxed);
    }
}

/// Where an own cycle is saved. Worlds of one name share a root folder, and the root's
/// `weather.dat` is the shared cycle, so each dimension's folder holds its own.
#[must_use]
pub fn own_weather_folder(level: &Level, dimension: &Dimension) -> PathBuf {
    canonical_dimension_folder(&level.level_folder.root_folder, dimension)
}

impl World {
    fn lock_weather_data(&self) -> std::sync::MutexGuard<'_, WeatherData> {
        self.weather_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn lock_weather(&self) -> std::sync::MutexGuard<'_, Weather> {
        self.weather
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The profile timing this world's weather cycle.
    #[must_use]
    pub fn weather_profile(&self) -> Arc<WeatherProfile> {
        self.lock_weather_data().profile.clone()
    }

    /// The current rain and thunder levels.
    #[must_use]
    pub fn weather_levels(&self) -> (f32, f32) {
        let weather = self.lock_weather();
        (weather.rain_level, weather.thunder_level)
    }

    /// Changes the weather cycle and fires an event for everything that flipped. A
    /// cancelled flip is put back. Flips caused by a `/weather clear` countdown can not be
    /// cancelled, or they would flip again every tick.
    pub fn change_weather(
        self: &Arc<Self>,
        cause: WeatherCause,
        edit: impl FnOnce(&mut WeatherData),
    ) {
        let (before, mark, flips, profile, cancellable) = {
            let mut data = self.lock_weather_data();
            let cancellable = cause != WeatherCause::Natural || data.clear_weather_time <= 0;
            let before = data.flags();
            edit(&mut data);
            let flips = data.flips_since(&before);
            let mark = data.writes.next();
            data.stamp_changes(&before, mark, !flips.is_empty());
            (before, mark, flips, data.profile.clone(), cancellable)
        };
        let Some(server) = self.server.upgrade().filter(|_| !flips.is_empty()) else {
            return;
        };

        let total = flips.len();
        let mut restored = 0;
        for (flag, to) in flips {
            let cancelled = match flag {
                Flag::Rain => {
                    let mut event = WeatherChangeEvent::new(self.clone(), to, cause);
                    event = server.plugin_manager.fire_blocking(&server, event);
                    event.cancelled
                }
                Flag::Thunder => {
                    let mut event = ThunderChangeEvent::new(self.clone(), to, cause);
                    event = server.plugin_manager.fire_blocking(&server, event);
                    event.cancelled
                }
                Flag::Phase(i) => {
                    let Some(phase) = profile.phases.get(i) else {
                        continue;
                    };
                    let mut event =
                        WeatherPhaseChangeEvent::new(self.clone(), phase.id.clone(), to, cause);
                    event = server.plugin_manager.fire_blocking(&server, event);
                    event.cancelled
                }
            };
            if cancelled && cancellable {
                // Natural timers already re-rolled; putting them back would flip again every tick.
                let timer = cause != WeatherCause::Natural;
                let mut data = self.lock_weather_data();
                data.restore(flag, &before, mark, timer, &profile);
                restored += 1;
                if timer && restored == total {
                    data.restore_timers(&before, mark, &profile);
                }
            }
        }
    }

    /// Sets the weather like `/weather` does.
    pub fn set_weather(
        self: &Arc<Self>,
        cause: WeatherCause,
        clear_time: i32,
        rain_time: i32,
        raining: bool,
        thundering: bool,
    ) {
        self.change_weather(cause, |data| {
            data.set_weather_parameters(clear_time, rain_time, raining, thundering);
        });
    }

    /// Starts or ends one of the weather profile's custom phases.
    pub fn set_weather_phase(
        self: &Arc<Self>,
        id: &str,
        active: bool,
        ticks: Option<i32>,
    ) -> Result<(), String> {
        let mut result = Ok(());
        self.change_weather(WeatherCause::Plugin, |data| {
            result = data.set_phase(id, active, ticks);
        });
        result
    }

    /// Sets the ticks left until the clear sky ends, the rain flips or the thunder flips.
    pub fn set_weather_durations(
        &self,
        clear: Option<i32>,
        rain: Option<i32>,
        thunder: Option<i32>,
    ) {
        self.lock_weather_data().set_durations(clear, rain, thunder);
    }

    /// A snapshot of this world's weather.
    #[must_use]
    pub fn weather_state(&self) -> WeatherState {
        let (rain_level, thunder_level) = self.weather_levels();
        let data = self.lock_weather_data();
        WeatherState {
            clear_weather_time: data.clear_weather_time,
            rain_time: data.rain_time,
            thunder_time: data.thunder_time,
            raining: data.raining,
            thundering: data.thundering,
            rain_level,
            thunder_level,
            phases: data
                .profile
                .phases
                .iter()
                .zip(&data.phases)
                .map(|(phase, state)| (phase.id.clone(), *state))
                .collect(),
        }
    }

    /// Advances the cycle and moves this world's levels towards it
    /// (vanilla `ServerLevel.advanceWeatherCycle`).
    pub fn tick_weather(self: &Arc<Self>) {
        if !self.can_have_weather() {
            return;
        }

        if self.should_advance_cycle() {
            self.change_weather(WeatherCause::Natural, WeatherData::advance_weather_cycle);
        }
        let tick = {
            let data = self.lock_weather_data();
            let mut weather = self.lock_weather();
            let tick = weather.tick(&data);
            self.weather_flags.store(&weather);
            tick
        };

        if tick.rain_changed {
            let (je, be) = rain_level_packets(tick.rain_level);
            self.broadcast_editioned(&je, &be);
        }
        if tick.thunder_changed {
            let (je, be) = thunder_level_packets(tick.thunder_level);
            self.broadcast_editioned(&je, &be);
        }
        if tick.raining_changed {
            self.announce_raining(&tick);
        }
    }

    pub(super) fn should_advance_cycle(&self) -> bool {
        self.level_info.load().game_rules.advance_weather
            && !matches!(self.weather_cycle, WeatherCycle::Fixed { .. })
    }

    /// Runs `send` for every world following the same weather cycle as this one. Like
    /// vanilla's single cycle, all of them hear about rain starting or stopping.
    fn for_each_cycle_world(&self, send: impl Fn(&Self)) {
        let Some(server) = self.server.upgrade() else {
            send(self);
            return;
        };
        for world in server.worlds.load().iter() {
            if Arc::ptr_eq(&world.weather_data, &self.weather_data) {
                send(world);
            }
        }
    }

    fn announce_raining(&self, tick: &WeatherTick) {
        let event = if self.is_raining() {
            GameEvent::BeginRaining
        } else {
            GameEvent::EndRaining
        };
        let begin_or_end = CGameEvent::new(event, 0.0);
        let (rain_je, rain_be) = rain_level_packets(tick.rain_level);
        let (thunder_je, thunder_be) = thunder_level_packets(tick.thunder_level);
        // Bedrock has no begin or end; its level events carry both.
        self.for_each_cycle_world(|world| {
            // Vanilla's `broadcastAll` also reaches dimensions without weather, whose
            // clients ignore it. A world with weather turned off would show the rain.
            if !world.can_have_weather() && can_have_weather(&world.dimension) {
                return;
            }
            world.broadcast_packet_all(&begin_or_end);
            world.broadcast_editioned(&rain_je, &rain_be);
            world.broadcast_editioned(&thunder_je, &thunder_be);
        });
    }

    /// Vanilla `PlayerList.sendLevelInfo`'s weather. Without rain vanilla sends nothing, as
    /// a new dimension's client level starts dry; a client moving between worlds of one
    /// dimension keeps its level though, so it is told the sky is clear.
    pub fn send_weather_info(&self, player: &Player) {
        let weather = *self.lock_weather();
        let raining = self.can_have_weather() && weather.is_raining();
        let (rain_je, rain_be) = rain_level_packets(weather.rain_level);
        let (thunder_je, thunder_be) = thunder_level_packets(weather.effective_thunder_level());
        match player.client.as_ref() {
            ClientPlatform::Java(_) => {
                if raining {
                    player.try_send_client_packet(&CGameEvent::new(GameEvent::BeginRaining, 0.0));
                    player.try_send_client_packet(&rain_je);
                    player.try_send_client_packet(&thunder_je);
                } else {
                    player
                        .try_send_client_packet(&CGameEvent::new(GameEvent::RainLevelChange, 0.0));
                    player.try_send_client_packet(&CGameEvent::new(
                        GameEvent::ThunderLevelChange,
                        0.0,
                    ));
                }
            }
            ClientPlatform::SimulatedPlayer(_) => {}
            ClientPlatform::Bedrock(client) => {
                for packet in [rain_be, thunder_be] {
                    if let Ok(data) = client.serialize_packet(&packet) {
                        client.try_enqueue_packet(data);
                    }
                }
            }
        }
    }

    /// The cycle and folder of the `weather.dat` this world autosaves, if any: its own
    /// cycle, or for the first world following the shared one, the server's.
    fn weather_save_target(&self) -> Option<(SharedWeatherData, PathBuf)> {
        match self.weather_cycle {
            WeatherCycle::Own => Some((
                self.weather_data.clone(),
                own_weather_folder(&self.level, &self.dimension),
            )),
            WeatherCycle::Fixed { .. } => None,
            WeatherCycle::Shared => {
                let server = self.server.upgrade()?;
                let first = server
                    .worlds
                    .load()
                    .iter()
                    .find(|world| Arc::ptr_eq(&world.weather_data, &server.weather_data))
                    .is_some_and(|world| std::ptr::eq(world.as_ref(), self));
                first.then(|| {
                    (
                        server.weather_data.clone(),
                        server.basic_config.get_world_path(),
                    )
                })
            }
        }
    }

    /// Vanilla's autosave writes `weather.dat` too. The file is written off the tick thread.
    pub(super) fn autosave_weather(&self) {
        let Some((data, folder)) = self.weather_save_target() else {
            return;
        };
        let name = self.get_world_name().to_owned();
        let save = move || {
            if let Err(e) = save_cycle(&data, &folder) {
                error!("Failed to save the weather of {name}: {e}");
            }
        };
        match self.level.rt_handle.get() {
            Some(runtime) => drop(runtime.spawn_blocking(save)),
            None => save(),
        }
    }

    /// Saves an own cycle with the world; shared cycles are saved with the server.
    pub(super) async fn save_own_weather(&self) {
        if self.weather_cycle != WeatherCycle::Own {
            return;
        }
        let data = self.weather_data.clone();
        let folder = own_weather_folder(&self.level, &self.dimension);
        let result = tokio::task::spawn_blocking(move || save_cycle(&data, &folder)).await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => error!(
                "Failed to save the weather of {}: {e}",
                self.get_world_name()
            ),
            Err(e) => error!(
                "Failed to save the weather of {}: {e}",
                self.get_world_name()
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use pumpkin_data::game_rules::{GameRule, GameRuleValue};
    use pumpkin_world::world_info::data_files::read_weather;

    #[test]
    fn clear_time_stops_the_weather() {
        let mut data = WeatherData {
            clear_weather_time: 2,
            raining: true,
            thundering: true,
            ..WeatherData::default()
        };
        data.advance_weather_cycle();
        assert_eq!(data.clear_weather_time, 1);
        assert!(!data.raining && !data.thundering);
        // The timers are set so the weather flips back once the clear time is over.
        assert_eq!((data.rain_time, data.thunder_time), (0, 0));
    }

    #[test]
    fn expired_timers_flip_and_reroll() {
        let mut data = WeatherData {
            rain_time: 1,
            thunder_time: 1,
            ..WeatherData::default()
        };
        data.advance_weather_cycle();
        assert!(data.raining && data.thundering);
        data.advance_weather_cycle();
        assert!((12_000..=24_000).contains(&data.rain_time));
        assert!((3_600..=15_600).contains(&data.thunder_time));
    }

    #[test]
    fn reset_keeps_the_clear_time() {
        let mut data = WeatherData::default();
        data.set_weather_parameters(50, 100, true, true);
        assert_eq!(data.thunder_time, 100);
        data.reset_weather_cycle();
        assert_eq!(data.clear_weather_time, 50);
        assert!(!data.raining && !data.thundering);
    }

    #[test]
    fn prepared_levels_need_rain_for_thunder() {
        let storm = Weather::prepared(&WeatherData {
            raining: true,
            thundering: true,
            ..WeatherData::default()
        });
        assert!(storm.is_raining() && storm.is_thundering());
        let dry_thunder = Weather::prepared(&WeatherData {
            thundering: true,
            ..WeatherData::default()
        });
        assert_eq!(
            (dry_thunder.rain_level, dry_thunder.thunder_level),
            (0.0, 0.0)
        );
        // Thunder without rain is not a storm.
        let dry = Weather {
            thunder_level: 1.0,
            ..Weather::default()
        };
        assert!(!dry.is_thundering());
    }

    #[test]
    fn levels_ease_towards_the_cycle() {
        let data = WeatherData {
            raining: true,
            ..WeatherData::default()
        };
        let mut weather = Weather::default();
        let tick = weather.tick(&data);
        assert!(tick.rain_changed && !tick.thunder_changed && !tick.raining_changed);
        for _ in 0..20 {
            weather.tick(&data);
        }
        assert!(weather.is_raining());
    }

    fn blood_moon() -> WeatherData {
        let profile = WeatherProfile::from_json(
            r#"{"phases":[{"id":"blood_moon","delay":[5,5],"duration":[3,3],"client_effect":"thunder"}]}"#,
        )
        .unwrap();
        WeatherData::default().with_profile(Arc::new(profile))
    }

    #[test]
    fn custom_phase_runs_its_own_cycle() {
        let mut data = blood_moon();
        data.advance_weather_cycle(); // rolls the delay
        assert_eq!(data.phases[0].time, 5);
        for _ in 0..5 {
            data.advance_weather_cycle();
        }
        assert!(data.phases[0].active);
        // The storm shows to clients although the vanilla cycle is dry.
        assert_eq!(data.effective(), (true, true));
        assert!(!data.raining && !data.thundering);
        for _ in 0..4 {
            data.advance_weather_cycle();
        }
        assert!(!data.phases[0].active);
    }

    #[test]
    fn phases_can_be_set_by_hand() {
        let mut data = blood_moon();
        data.set_phase("blood_moon", true, Some(100)).unwrap();
        assert_eq!((data.phases[0].active, data.phases[0].time), (true, 100));
        assert!(data.set_phase("nope", true, None).is_err());
        data.reset_weather_cycle();
        assert!(!data.phases[0].active);
    }

    #[test]
    fn flips_are_seen_and_restored() {
        let mut data = blood_moon();
        let before = data.flags();
        data.raining = true;
        data.rain_time = 99;
        data.phases[0].active = true;
        let flips = data.flips_since(&before);
        let mark = data.writes.next();
        let profile = data.profile.clone();
        assert_eq!(flips.len(), 2);
        for (flag, _) in flips {
            data.restore(flag, &before, mark, true, &profile);
        }
        assert!(!data.raining && !data.phases[0].active);
        assert_eq!(data.rain_time, before.rain_time);
    }

    #[test]
    fn restore_keeps_handler_edits() {
        let mut data = WeatherData::default();
        let before = data.flags();
        data.set_weather_parameters(0, 99, true, false);
        let mark = data.writes.next();
        let profile = data.profile.clone();
        // A handler sets the same duration the command did while the event runs.
        data.set_durations(None, Some(99), None);
        data.restore(Flag::Rain, &before, mark, true, &profile);
        data.restore_timers(&before, mark, &profile);
        assert!(!data.raining);
        assert_eq!(data.rain_time, 99);
        // The thunder countdown the command set is put back.
        assert_eq!(data.thunder_time, before.thunder_time);
    }

    #[test]
    fn restore_skips_phases_of_another_profile() {
        let mut data = blood_moon();
        let before = data.flags();
        data.phases[0].active = true;
        let mark = data.writes.next();
        let other = Arc::new(WeatherProfile::clone(&data.profile));
        data.restore(Flag::Phase(0), &before, mark, true, &other);
        assert!(data.phases[0].active);
    }

    #[test]
    fn phases_survive_a_save() {
        let mut data = blood_moon();
        data.set_phase("blood_moon", true, Some(77)).unwrap();
        let file = data.to_file();

        let mut loaded = WeatherData::from_file(&file).with_profile(data.profile.clone());
        loaded.restore_phases(&file.custom_phases);
        assert_eq!((loaded.phases[0].active, loaded.phases[0].time), (true, 77));
        // A phase the profile no longer has is dropped quietly.
        let mut other = WeatherData::default();
        other.restore_phases(&file.custom_phases);
        assert!(other.phases.is_empty());
    }

    #[test]
    fn bedrock_levels_use_start_and_stop_events() {
        let (_, start) = rain_level_packets(0.5);
        assert_eq!(start.event_id.0, LevelEvent::StartRaining as i32);
        assert_eq!(start.data.0, 32767);
        let (_, stop) = rain_level_packets(0.0);
        assert_eq!(stop.event_id.0, LevelEvent::StopRaining as i32);
        assert_eq!(stop.data.0, 0);
        let (_, storm) = thunder_level_packets(1.0);
        assert_eq!(storm.event_id.0, LevelEvent::StartThunderstorm as i32);
        assert_eq!(storm.data.0, 65535);
    }

    #[test]
    fn only_skylit_open_dimensions_have_weather() {
        assert!(can_have_weather(&Dimension::OVERWORLD));
        assert!(!can_have_weather(&Dimension::THE_NETHER));
        assert!(!can_have_weather(&Dimension::THE_END));
    }

    #[tokio::test]
    async fn countdowns_follow_advance_weather_rule() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.set_weather(WeatherCause::Command, 0, 2, true, true);

        world.set_game_rule(&GameRule::AdvanceWeather, GameRuleValue::Bool(false));
        world.tick_weather();
        let state = world.weather_state();
        assert_eq!((state.rain_time, state.thunder_time), (2, 2));
        assert!(state.rain_level > 0.0 && state.thunder_level > 0.0);

        world.set_game_rule(&GameRule::AdvanceWeather, GameRuleValue::Bool(true));
        world.tick_weather();
        let state = world.weather_state();
        assert_eq!((state.rain_time, state.thunder_time), (1, 1));
        world.tick_weather();
        let state = world.weather_state();
        assert!(!state.raining && !state.thundering);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn raining_follows_the_levels() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        world.set_weather(WeatherCause::Command, 0, 1000, true, true);
        // The lock-free flags agree with the levels after every tick, and like vanilla's
        // `isRaining` and `isThundering` they wait for the levels to pass 0.2 and 0.9.
        for tick in 1..=100 {
            world.tick_weather();
            let weather = *world.lock_weather();
            assert_eq!(world.is_raining(), weather.is_raining(), "tick {tick}");
            assert_eq!(
                world.is_thundering(),
                weather.is_thundering(),
                "tick {tick}"
            );
            if tick < 15 {
                assert!(!world.is_raining());
            }
        }
        assert!(world.is_raining() && world.is_thundering());

        world.level.shutdown().await;
        Ok(())
    }

    #[test]
    fn saved_cycle_reads_back() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let mut data = blood_moon();
        data.set_weather_parameters(5, 300, true, false);
        data.set_phase("blood_moon", true, Some(40))?;
        save_cycle(&Mutex::new(data), folder.path())?;

        let file = read_weather(folder.path());
        assert_eq!(file.data_version, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
        assert_eq!(
            (file.clear_weather_time, file.rain_time, file.thunder_time),
            (5, 300, 300)
        );
        assert!(file.raining && !file.thundering);
        assert_eq!(file.custom_phases[0].time, 40);
        // The temporary file is renamed over `weather.dat`, so none is left behind.
        let leftovers = std::fs::read_dir(folder.path().join("data").join("minecraft"))?
            .filter(|entry| {
                entry
                    .as_ref()
                    .is_ok_and(|entry| entry.file_name() != "weather.dat")
            })
            .count();
        assert_eq!(leftovers, 0);
        Ok(())
    }
}
