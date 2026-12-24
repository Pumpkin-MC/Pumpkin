use crate::assets::{read_data_json, read_json};
use crate::names;
use proc_macro2::{Ident, TokenStream};
use quote::{format_ident, quote};

#[derive(serde::Deserialize)]
struct AttributeDef {
    id: u8,
    name: String,
    #[serde(rename = "type")]
    attr_type: String,
    syncable: bool,
    positional: bool,
    spatially_interpolated: bool,
}

#[derive(serde::Deserialize)]
struct TimelineJson {
    #[serde(default)]
    period_ticks: Option<i32>,
    #[serde(default)]
    time_markers: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    tracks: std::collections::BTreeMap<String, TimelineTrackJson>,
}

#[derive(serde::Deserialize)]
struct TimelineTrackJson {
    #[serde(default)]
    keyframes: Vec<KeyframeJson>,
}

#[derive(serde::Deserialize)]
struct KeyframeJson {
    ticks: i32,
    value: serde_json::Value,
}

impl TimelineJson {
    fn period(&self) -> i32 {
        self.period_ticks.expect("timeline without period_ticks")
    }

    /// Converts every keyframe of a vanilla track, failing if the track is gone or its value
    /// type changed.
    fn keyframes<T>(
        &self,
        track: &str,
        value: impl Fn(&serde_json::Value) -> Option<T>,
        to_tokens: impl Fn(i32, T) -> TokenStream,
    ) -> Vec<TokenStream> {
        self.tracks
            .get(&format!("minecraft:{track}"))
            .unwrap_or_else(|| panic!("timeline track {track} is missing"))
            .keyframes
            .iter()
            .map(|keyframe| {
                let value = value(&keyframe.value).unwrap_or_else(|| {
                    panic!("unexpected {track} keyframe value {}", keyframe.value)
                });
                to_tokens(keyframe.ticks, value)
            })
            .collect()
    }

    fn floats(&self, track: &str) -> Vec<TokenStream> {
        self.keyframes(
            track,
            |value| value.as_f64().map(|value| value as f32),
            |ticks, value| quote! { FloatKeyframe::new(#ticks, #value) },
        )
    }

    fn bools(&self, track: &str) -> Vec<TokenStream> {
        self.keyframes(
            track,
            serde_json::Value::as_bool,
            |ticks, value| quote! { BoolKeyframe::new(#ticks, #value) },
        )
    }

    fn idents(
        &self,
        track: &str,
        to_tokens: impl Fn(i32, Ident) -> TokenStream,
    ) -> Vec<TokenStream> {
        self.keyframes(
            track,
            |value| {
                let name = value.as_str()?;
                let name = names::bare(name);
                Some(names::pascal(&name))
            },
            to_tokens,
        )
    }
}

/// `NAME_TIME_MARKER` constants for each time marker of a timeline. A marker is either its
/// tick or an object with `ticks`.
fn time_marker_consts(timeline: &TimelineJson) -> Vec<TokenStream> {
    timeline
        .time_markers
        .iter()
        .filter_map(|(name, marker)| {
            let ticks = marker
                .as_i64()
                .or_else(|| marker.get("ticks")?.as_i64())
                .and_then(|ticks| i32::try_from(ticks).ok())?;
            let ident = format_ident!("{}_TIME_MARKER", names::bare(name).to_uppercase());
            Some(quote! { pub const #ident: i32 = #ticks; })
        })
        .collect()
}

pub fn build() -> TokenStream {
    let day: TimelineJson = read_data_json("timeline/day.json");
    let day_time_markers = time_marker_consts(&day);
    let period_ticks = day.period();
    let sky_light_level_keyframes = day.floats("gameplay/sky_light_level");
    let monsters_burn_keyframes = day.bools("gameplay/monsters_burn");
    let bees_stay_in_hive_keyframes = day.bools("gameplay/bees_stay_in_hive");
    let creaking_active_keyframes = day.bools("gameplay/creaking_active");
    let eyeblossom_open_keyframes = day.bools("gameplay/eyeblossom_open");
    let cat_waking_up_gift_chance_keyframes = day.floats("gameplay/cat_waking_up_gift_chance");

    let moon: TimelineJson = read_data_json("timeline/moon.json");
    let moon_period_ticks = moon.period();
    let surface_slime_spawn_chance_keyframes = moon.floats("gameplay/surface_slime_spawn_chance");
    let moon_phase_keyframes = moon.idents(
        "visual/moon_phase",
        |ticks, phase| quote! { MoonPhaseKeyframe::new(#ticks, MoonPhase::#phase) },
    );

    let early_game: TimelineJson = read_data_json("timeline/early_game.json");
    let can_pillager_patrol_spawn_keyframes =
        early_game.bools("gameplay/can_pillager_patrol_spawn");

    let villager_schedule: TimelineJson = read_data_json("timeline/villager_schedule.json");
    let schedule_period_ticks = villager_schedule.period();
    let activity_keyframe =
        |ticks, activity| quote! { ActivityKeyframe::new(#ticks, Activity::#activity) };
    let villager_activity_keyframes =
        villager_schedule.idents("gameplay/villager_activity", activity_keyframe);
    let baby_villager_activity_keyframes =
        villager_schedule.idents("gameplay/baby_villager_activity", activity_keyframe);

    let mut variants = TokenStream::new();
    let mut to_name_match = TokenStream::new();
    let mut to_resource_match = TokenStream::new();
    let mut to_id_match = TokenStream::new();
    let mut from_id_match = TokenStream::new();
    let mut from_name_match = TokenStream::new();
    let mut to_type_match = TokenStream::new();
    let mut syncable_match = TokenStream::new();
    let mut positional_match = TokenStream::new();
    let mut spatially_interpolated_match = TokenStream::new();

    let attributes: Vec<AttributeDef> = read_json("environment_attributes.json");
    for def in attributes {
        let ident = names::pascal(&def.name);
        let id_lit = def.id;
        let name_str = def.name;
        let resource_str = format!("minecraft:{name_str}");
        let type_ident = names::pascal(&def.attr_type);
        let syncable = def.syncable;
        let positional = def.positional;
        let spatially_interpolated = def.spatially_interpolated;

        variants.extend(quote! {
            #ident,
        });

        to_id_match.extend(quote! {
            Self::#ident => #id_lit,
        });

        from_id_match.extend(quote! {
            #id_lit => Some(Self::#ident),
        });

        to_name_match.extend(quote! {
            Self::#ident => #name_str,
        });

        to_resource_match.extend(quote! {
            Self::#ident => #resource_str,
        });

        from_name_match.extend(quote! {
            #name_str | #resource_str => Some(Self::#ident),
        });

        to_type_match.extend(quote! {
            Self::#ident => EnvironmentAttributeType::#type_ident,
        });

        syncable_match.extend(quote! {
            Self::#ident => #syncable,
        });

        positional_match.extend(quote! {
            Self::#ident => #positional,
        });

        spatially_interpolated_match.extend(quote! {
            Self::#ident => #spatially_interpolated,
        });
    }

    quote! {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum EnvironmentAttributeType {
            RgbColor,
            ArgbColor,
            Float,
            AngleDegrees,
            Boolean,
            TriState,
            MoonPhase,
            Activity,
            BedRule,
            Particle,
            AmbientParticles,
            BackgroundMusic,
            AmbientSounds,
            MobSpawnSettings,
            Integer,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum EnvironmentAttribute {
            #variants
        }

        impl EnvironmentAttribute {
            #[must_use]
            pub const fn id(&self) -> u8 {
                match self {
                    #to_id_match
                }
            }

            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    #to_name_match
                }
            }

            #[must_use]
            pub const fn resource_location(&self) -> &'static str {
                match self {
                    #to_resource_match
                }
            }

            #[must_use]
            pub const fn attribute_type(&self) -> EnvironmentAttributeType {
                match self {
                    #to_type_match
                }
            }

            #[must_use]
            pub const fn is_syncable(&self) -> bool {
                match self {
                    #syncable_match
                }
            }

            #[must_use]
            pub const fn is_positional(&self) -> bool {
                match self {
                    #positional_match
                }
            }

            #[must_use]
            pub const fn is_spatially_interpolated(&self) -> bool {
                match self {
                    #spatially_interpolated_match
                }
            }

            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    #from_name_match
                    _ => None,
                }
            }

            #[must_use]
            pub const fn from_id(id: u8) -> Option<Self> {
                match id {
                    #from_id_match
                    _ => None,
                }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq)]
        pub struct FloatKeyframe {
            pub ticks: i32,
            pub value: f32,
        }

        impl FloatKeyframe {
            pub const fn new(ticks: i32, value: f32) -> Self {
                Self { ticks, value }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct BoolKeyframe {
            pub ticks: i32,
            pub value: bool,
        }

        impl BoolKeyframe {
            pub const fn new(ticks: i32, value: bool) -> Self {
                Self { ticks, value }
            }
        }

        pub struct DayTimeline;

        impl DayTimeline {
            pub const PERIOD_TICKS: i32 = #period_ticks;
            #(#day_time_markers)*
            pub const SKY_LIGHT_LEVEL_KEYFRAMES: &'static [FloatKeyframe] = &[
                #(#sky_light_level_keyframes),*
            ];
            pub const MONSTERS_BURN_KEYFRAMES: &'static [BoolKeyframe] = &[
                #(#monsters_burn_keyframes),*
            ];
            pub const BEES_STAY_IN_HIVE_KEYFRAMES: &'static [BoolKeyframe] = &[
                #(#bees_stay_in_hive_keyframes),*
            ];
            pub const CREAKING_ACTIVE_KEYFRAMES: &'static [BoolKeyframe] = &[
                #(#creaking_active_keyframes),*
            ];
            pub const EYEBLOSSOM_OPEN_KEYFRAMES: &'static [BoolKeyframe] = &[
                #(#eyeblossom_open_keyframes),*
            ];
            pub const CAT_WAKING_UP_GIFT_CHANCE_KEYFRAMES: &'static [FloatKeyframe] = &[
                #(#cat_waking_up_gift_chance_keyframes),*
            ];
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum MoonPhase {
            FullMoon,
            WaningGibbous,
            ThirdQuarter,
            WaningCrescent,
            NewMoon,
            WaxingCrescent,
            FirstQuarter,
            WaxingGibbous,
        }

        impl MoonPhase {
            #[must_use]
            pub const fn index(&self) -> u8 {
                match self {
                    Self::FullMoon => 0,
                    Self::WaningGibbous => 1,
                    Self::ThirdQuarter => 2,
                    Self::WaningCrescent => 3,
                    Self::NewMoon => 4,
                    Self::WaxingCrescent => 5,
                    Self::FirstQuarter => 6,
                    Self::WaxingGibbous => 7,
                }
            }

            #[must_use]
            pub const fn from_index(index: u8) -> Option<Self> {
                match index {
                    0 => Some(Self::FullMoon),
                    1 => Some(Self::WaningGibbous),
                    2 => Some(Self::ThirdQuarter),
                    3 => Some(Self::WaningCrescent),
                    4 => Some(Self::NewMoon),
                    5 => Some(Self::WaxingCrescent),
                    6 => Some(Self::FirstQuarter),
                    7 => Some(Self::WaxingGibbous),
                    _ => None,
                }
            }

            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    Self::FullMoon => "full_moon",
                    Self::WaningGibbous => "waning_gibbous",
                    Self::ThirdQuarter => "third_quarter",
                    Self::WaningCrescent => "waning_crescent",
                    Self::NewMoon => "new_moon",
                    Self::WaxingCrescent => "waxing_crescent",
                    Self::FirstQuarter => "first_quarter",
                    Self::WaxingGibbous => "waxing_gibbous",
                }
            }

            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    "full_moon" => Some(Self::FullMoon),
                    "waning_gibbous" => Some(Self::WaningGibbous),
                    "third_quarter" => Some(Self::ThirdQuarter),
                    "waning_crescent" => Some(Self::WaningCrescent),
                    "new_moon" => Some(Self::NewMoon),
                    "waxing_crescent" => Some(Self::WaxingCrescent),
                    "first_quarter" => Some(Self::FirstQuarter),
                    "waxing_gibbous" => Some(Self::WaxingGibbous),
                    _ => None,
                }
            }

            #[must_use]
            pub const fn start_tick(&self) -> i32 {
                self.index() as i32 * 24000
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct MoonPhaseKeyframe {
            pub ticks: i32,
            pub value: MoonPhase,
        }

        impl MoonPhaseKeyframe {
            pub const fn new(ticks: i32, value: MoonPhase) -> Self {
                Self { ticks, value }
            }
        }

        pub struct MoonTimeline;

        impl MoonTimeline {
            pub const PERIOD_TICKS: i32 = #moon_period_ticks;
            pub const SURFACE_SLIME_SPAWN_CHANCE_KEYFRAMES: &'static [FloatKeyframe] = &[
                #(#surface_slime_spawn_chance_keyframes),*
            ];
            pub const MOON_PHASE_KEYFRAMES: &'static [MoonPhaseKeyframe] = &[
                #(#moon_phase_keyframes),*
            ];
        }

        pub struct EarlyGameTimeline;

        impl EarlyGameTimeline {
            pub const CAN_PILLAGER_PATROL_SPAWN_KEYFRAMES: &'static [BoolKeyframe] = &[
                #(#can_pillager_patrol_spawn_keyframes),*
            ];
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Activity {
            Core,
            Idle,
            Work,
            Play,
            Rest,
            Meet,
            Panic,
            Raid,
            PreRaid,
            Hide,
            Fight,
            Celebrate,
            AdmireItem,
            Avoid,
            Ride,
            PlayDead,
            LongJump,
            Ram,
            Tongue,
            Swim,
            LaySpawn,
            Sniff,
            Investigate,
            Roar,
            Emerge,
            Dig,
        }

        impl Activity {
            #[must_use]
            pub const fn name(&self) -> &'static str {
                match self {
                    Self::Core => "core",
                    Self::Idle => "idle",
                    Self::Work => "work",
                    Self::Play => "play",
                    Self::Rest => "rest",
                    Self::Meet => "meet",
                    Self::Panic => "panic",
                    Self::Raid => "raid",
                    Self::PreRaid => "pre_raid",
                    Self::Hide => "hide",
                    Self::Fight => "fight",
                    Self::Celebrate => "celebrate",
                    Self::AdmireItem => "admire_item",
                    Self::Avoid => "avoid",
                    Self::Ride => "ride",
                    Self::PlayDead => "play_dead",
                    Self::LongJump => "long_jump",
                    Self::Ram => "ram",
                    Self::Tongue => "tongue",
                    Self::Swim => "swim",
                    Self::LaySpawn => "lay_spawn",
                    Self::Sniff => "sniff",
                    Self::Investigate => "investigate",
                    Self::Roar => "roar",
                    Self::Emerge => "emerge",
                    Self::Dig => "dig",
                }
            }

            #[must_use]
            pub fn from_name(name: &str) -> Option<Self> {
                let name = name.strip_prefix("minecraft:").unwrap_or(name);
                match name {
                    "core" => Some(Self::Core),
                    "idle" => Some(Self::Idle),
                    "work" => Some(Self::Work),
                    "play" => Some(Self::Play),
                    "rest" => Some(Self::Rest),
                    "meet" => Some(Self::Meet),
                    "panic" => Some(Self::Panic),
                    "raid" => Some(Self::Raid),
                    "pre_raid" => Some(Self::PreRaid),
                    "hide" => Some(Self::Hide),
                    "fight" => Some(Self::Fight),
                    "celebrate" => Some(Self::Celebrate),
                    "admire_item" => Some(Self::AdmireItem),
                    "avoid" => Some(Self::Avoid),
                    "ride" => Some(Self::Ride),
                    "play_dead" => Some(Self::PlayDead),
                    "long_jump" => Some(Self::LongJump),
                    "ram" => Some(Self::Ram),
                    "tongue" => Some(Self::Tongue),
                    "swim" => Some(Self::Swim),
                    "lay_spawn" => Some(Self::LaySpawn),
                    "sniff" => Some(Self::Sniff),
                    "investigate" => Some(Self::Investigate),
                    "roar" => Some(Self::Roar),
                    "emerge" => Some(Self::Emerge),
                    "dig" => Some(Self::Dig),
                    _ => None,
                }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub struct ActivityKeyframe {
            pub ticks: i32,
            pub value: Activity,
        }

        impl ActivityKeyframe {
            pub const fn new(ticks: i32, value: Activity) -> Self {
                Self { ticks, value }
            }
        }

        pub struct VillagerScheduleTimeline;

        impl VillagerScheduleTimeline {
            pub const PERIOD_TICKS: i32 = #schedule_period_ticks;
            pub const VILLAGER_ACTIVITY_KEYFRAMES: &'static [ActivityKeyframe] = &[
                #(#villager_activity_keyframes),*
            ];
            pub const BABY_VILLAGER_ACTIVITY_KEYFRAMES: &'static [ActivityKeyframe] = &[
                #(#baby_villager_activity_keyframes),*
            ];
        }

        /// Samples a cyclic float keyframe track with linear interpolation across `period_ticks`.
        #[must_use]
        pub fn sample_float_track(keyframes: &[FloatKeyframe], period_ticks: i32, ticks: i64) -> f32 {
            if keyframes.is_empty() {
                return 1.0;
            }
            if keyframes.len() == 1 {
                return keyframes[0].value;
            }
            let t = ticks.rem_euclid(period_ticks as i64) as f32;
            let n = keyframes.len();
            let first = &keyframes[0];
            let last = &keyframes[n - 1];

            if t <= first.ticks as f32 {
                let seg_len = (first.ticks + period_ticks - last.ticks) as f32;
                if seg_len <= 0.0 {
                    return first.value;
                }
                let alpha = (t + period_ticks as f32 - last.ticks as f32) / seg_len;
                return last.value + alpha * (first.value - last.value);
            }
            if t >= last.ticks as f32 {
                let seg_len = (first.ticks + period_ticks - last.ticks) as f32;
                if seg_len <= 0.0 {
                    return last.value;
                }
                let alpha = (t - last.ticks as f32) / seg_len;
                return last.value + alpha * (first.value - last.value);
            }

            for i in 0..n - 1 {
                let k1 = &keyframes[i];
                let k2 = &keyframes[i + 1];
                if t >= k1.ticks as f32 && t <= k2.ticks as f32 {
                    let seg_len = (k2.ticks - k1.ticks) as f32;
                    if seg_len <= 0.0 {
                        return k1.value;
                    }
                    let alpha = (t - k1.ticks as f32) / seg_len;
                    return k1.value + alpha * (k2.value - k1.value);
                }
            }

            last.value
        }

        /// Samples a cyclic float keyframe track with step interpolation (constant easing) across `period_ticks`.
        #[must_use]
        pub fn sample_step_float_track(keyframes: &[FloatKeyframe], period_ticks: i32, ticks: i64) -> f32 {
            if keyframes.is_empty() {
                return 0.0;
            }
            let t = ticks.rem_euclid(period_ticks as i64) as i32;
            let mut current = keyframes[keyframes.len() - 1].value;
            for kf in keyframes {
                if t >= kf.ticks {
                    current = kf.value;
                } else {
                    break;
                }
            }
            current
        }

        /// Samples a cyclic boolean keyframe track (step function) across `period_ticks`.
        #[must_use]
        pub fn sample_bool_track(keyframes: &[BoolKeyframe], period_ticks: i32, ticks: i64) -> bool {
            if keyframes.is_empty() {
                return false;
            }
            let t = ticks.rem_euclid(period_ticks as i64) as i32;
            let mut current = keyframes[keyframes.len() - 1].value;
            for kf in keyframes {
                if t >= kf.ticks {
                    current = kf.value;
                } else {
                    break;
                }
            }
            current
        }

        /// Samples an unbounded (non-cyclic) boolean keyframe track (step function).
        #[must_use]
        pub fn sample_unbounded_bool_track(keyframes: &[BoolKeyframe], ticks: i64) -> bool {
            if keyframes.is_empty() {
                return false;
            }
            let mut current = keyframes[0].value;
            for kf in keyframes {
                if ticks >= kf.ticks as i64 {
                    current = kf.value;
                } else {
                    break;
                }
            }
            current
        }

        /// Samples a cyclic moon phase keyframe track across `period_ticks`.
        #[must_use]
        pub fn sample_moon_phase_track(keyframes: &[MoonPhaseKeyframe], period_ticks: i32, ticks: i64) -> MoonPhase {
            if keyframes.is_empty() {
                return MoonPhase::FullMoon;
            }
            let t = ticks.rem_euclid(period_ticks as i64) as i32;
            let mut current = keyframes[keyframes.len() - 1].value;
            for kf in keyframes {
                if t >= kf.ticks {
                    current = kf.value;
                } else {
                    break;
                }
            }
            current
        }

        /// Samples a cyclic activity keyframe track across `period_ticks`.
        #[must_use]
        pub fn sample_activity_track(keyframes: &[ActivityKeyframe], period_ticks: i32, ticks: i64) -> Activity {
            if keyframes.is_empty() {
                return Activity::Idle;
            }
            let t = ticks.rem_euclid(period_ticks as i64) as i32;
            let mut current = keyframes[keyframes.len() - 1].value;
            for kf in keyframes {
                if t >= kf.ticks {
                    current = kf.value;
                } else {
                    break;
                }
            }
            current
        }
    }
}
