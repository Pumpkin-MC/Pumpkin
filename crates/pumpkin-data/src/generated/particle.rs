/* This file is generated. Do not edit manually. */
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Particle {
    AngryVillager,
    Block,
    BlockMarker,
    Bubble,
    SulfurBubbles,
    NoxiousGas,
    NoxiousGasCloud,
    Geyser,
    GeyserBase,
    GeyserPoof,
    GeyserPlume,
    Cloud,
    CopperFireFlame,
    Crit,
    DamageIndicator,
    DragonBreath,
    DrippingLava,
    FallingLava,
    LandingLava,
    DrippingWater,
    FallingWater,
    Dust,
    DustColorTransition,
    Effect,
    ElderGuardian,
    EnchantedHit,
    Enchant,
    EndRod,
    EntityEffect,
    ExplosionEmitter,
    Explosion,
    Freezing,
    Gust,
    SmallGust,
    GustEmitterLarge,
    GustEmitterSmall,
    SonicBoom,
    FallingDust,
    Firework,
    Fishing,
    Flame,
    Infested,
    CherryLeaves,
    PaleOakLeaves,
    RedPoplarLeaves,
    OrangePoplarLeaves,
    YellowPoplarLeaves,
    TintedLeaves,
    SculkSoul,
    SculkCharge,
    SculkChargePop,
    SoulFireFlame,
    Soul,
    Flash,
    HappyVillager,
    Composter,
    Heart,
    InstantEffect,
    Item,
    Vibration,
    Trail,
    PauseMobGrowth,
    ResetMobGrowth,
    ItemSlime,
    ItemCobweb,
    LargeSmoke,
    Lava,
    Mycelium,
    Note,
    Poof,
    Portal,
    Rain,
    Smoke,
    WhiteSmoke,
    Sneeze,
    Spit,
    SquidInk,
    SweepAttack,
    TotemOfUndying,
    Underwater,
    Splash,
    Witch,
    BubblePop,
    CurrentDown,
    BubbleColumnUp,
    Nautilus,
    Dolphin,
    CampfireCosySmoke,
    CampfireSignalSmoke,
    DrippingHoney,
    FallingHoney,
    LandingHoney,
    FallingNectar,
    FallingSporeBlossom,
    Ash,
    CrimsonSpore,
    WarpedSpore,
    SporeBlossomAir,
    DrippingObsidianTear,
    FallingObsidianTear,
    LandingObsidianTear,
    ReversePortal,
    WhiteAsh,
    SmallFlame,
    Snowflake,
    DrippingDripstoneLava,
    FallingDripstoneLava,
    DrippingDripstoneWater,
    FallingDripstoneWater,
    GlowSquidInk,
    Glow,
    WaxOn,
    WaxOff,
    ElectricSpark,
    Scrape,
    Shriek,
    EggCrack,
    DustPlume,
    TrialSpawnerDetection,
    TrialSpawnerDetectionOminous,
    VaultConnection,
    DustPillar,
    OminousSpawning,
    RaidOmen,
    TrialOmen,
    BlockCrumble,
    Firefly,
    SulfurCubeGoo,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticleField {
    BlockState,
    Float,
    Int,
    ItemStack,
    PositionSource,
    VarInt,
    Vec3,
}
impl Particle {
    pub const CLOSED_EYEBLOSSOM_TRAIL_COLOR: i32 = 6250335i32;
    pub const OPEN_EYEBLOSSOM_TRAIL_COLOR: i32 = 16545810i32;
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub const fn option_fields(self) -> &'static [ParticleField] {
        match self {
            Self::AngryVillager
            | Self::Bubble
            | Self::SulfurBubbles
            | Self::NoxiousGas
            | Self::NoxiousGasCloud
            | Self::Cloud
            | Self::CopperFireFlame
            | Self::Crit
            | Self::DamageIndicator
            | Self::DrippingLava
            | Self::FallingLava
            | Self::LandingLava
            | Self::DrippingWater
            | Self::FallingWater
            | Self::ElderGuardian
            | Self::EnchantedHit
            | Self::Enchant
            | Self::EndRod
            | Self::ExplosionEmitter
            | Self::Explosion
            | Self::Freezing
            | Self::Gust
            | Self::SmallGust
            | Self::GustEmitterLarge
            | Self::GustEmitterSmall
            | Self::SonicBoom
            | Self::Firework
            | Self::Fishing
            | Self::Flame
            | Self::Infested
            | Self::CherryLeaves
            | Self::PaleOakLeaves
            | Self::RedPoplarLeaves
            | Self::OrangePoplarLeaves
            | Self::YellowPoplarLeaves
            | Self::SculkSoul
            | Self::SculkChargePop
            | Self::SoulFireFlame
            | Self::Soul
            | Self::HappyVillager
            | Self::Composter
            | Self::Heart
            | Self::PauseMobGrowth
            | Self::ResetMobGrowth
            | Self::ItemSlime
            | Self::ItemCobweb
            | Self::LargeSmoke
            | Self::Lava
            | Self::Mycelium
            | Self::Note
            | Self::Poof
            | Self::Portal
            | Self::Rain
            | Self::Smoke
            | Self::WhiteSmoke
            | Self::Sneeze
            | Self::Spit
            | Self::SquidInk
            | Self::SweepAttack
            | Self::TotemOfUndying
            | Self::Underwater
            | Self::Splash
            | Self::Witch
            | Self::BubblePop
            | Self::Nautilus
            | Self::Dolphin
            | Self::CampfireCosySmoke
            | Self::CampfireSignalSmoke
            | Self::DrippingHoney
            | Self::FallingHoney
            | Self::LandingHoney
            | Self::FallingNectar
            | Self::FallingSporeBlossom
            | Self::Ash
            | Self::CrimsonSpore
            | Self::WarpedSpore
            | Self::SporeBlossomAir
            | Self::DrippingObsidianTear
            | Self::FallingObsidianTear
            | Self::LandingObsidianTear
            | Self::ReversePortal
            | Self::WhiteAsh
            | Self::SmallFlame
            | Self::Snowflake
            | Self::DrippingDripstoneLava
            | Self::FallingDripstoneLava
            | Self::DrippingDripstoneWater
            | Self::FallingDripstoneWater
            | Self::GlowSquidInk
            | Self::Glow
            | Self::WaxOn
            | Self::WaxOff
            | Self::ElectricSpark
            | Self::Scrape
            | Self::EggCrack
            | Self::DustPlume
            | Self::TrialSpawnerDetection
            | Self::TrialSpawnerDetectionOminous
            | Self::VaultConnection
            | Self::OminousSpawning
            | Self::RaidOmen
            | Self::TrialOmen
            | Self::Firefly
            | Self::SulfurCubeGoo => &[],
            Self::Block
            | Self::BlockMarker
            | Self::FallingDust
            | Self::DustPillar
            | Self::BlockCrumble => &[ParticleField::BlockState],
            Self::DragonBreath | Self::SculkCharge | Self::CurrentDown | Self::BubbleColumnUp => {
                &[ParticleField::Float]
            }
            Self::Geyser
            | Self::GeyserPlume
            | Self::EntityEffect
            | Self::TintedLeaves
            | Self::Flash => &[ParticleField::Int],
            Self::GeyserBase
            | Self::GeyserPoof
            | Self::Dust
            | Self::Effect
            | Self::InstantEffect => &[ParticleField::Int, ParticleField::Float],
            Self::DustColorTransition => {
                &[ParticleField::Int, ParticleField::Int, ParticleField::Float]
            }
            Self::Item => &[ParticleField::ItemStack],
            Self::Vibration => &[ParticleField::PositionSource, ParticleField::VarInt],
            Self::Shriek => &[ParticleField::VarInt],
            Self::Trail => &[
                ParticleField::Vec3,
                ParticleField::Int,
                ParticleField::VarInt,
            ],
        }
    }
    #[doc = r" Options encoded by the vanilla codec for an empty argument compound."]
    #[must_use]
    pub const fn default_options(self) -> Option<&'static [u8]> {
        match self {
            Self::DragonBreath => Some(&[63u8, 128u8, 0u8, 0u8]),
            Self::Effect => Some(&[255u8, 255u8, 255u8, 255u8, 63u8, 128u8, 0u8, 0u8]),
            Self::InstantEffect => Some(&[255u8, 255u8, 255u8, 255u8, 63u8, 128u8, 0u8, 0u8]),
            Self::BubbleColumnUp => Some(&[0u8, 0u8, 0u8, 0u8]),
            _ if self.option_fields().is_empty() => Some(&[]),
            _ => None,
        }
    }
    #[doc = r" Try to parse a `Particle` from a resource location string."]
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "angry_villager" => Some(Self::AngryVillager),
            "block" => Some(Self::Block),
            "block_marker" => Some(Self::BlockMarker),
            "bubble" => Some(Self::Bubble),
            "sulfur_bubbles" => Some(Self::SulfurBubbles),
            "noxious_gas" => Some(Self::NoxiousGas),
            "noxious_gas_cloud" => Some(Self::NoxiousGasCloud),
            "geyser" => Some(Self::Geyser),
            "geyser_base" => Some(Self::GeyserBase),
            "geyser_poof" => Some(Self::GeyserPoof),
            "geyser_plume" => Some(Self::GeyserPlume),
            "cloud" => Some(Self::Cloud),
            "copper_fire_flame" => Some(Self::CopperFireFlame),
            "crit" => Some(Self::Crit),
            "damage_indicator" => Some(Self::DamageIndicator),
            "dragon_breath" => Some(Self::DragonBreath),
            "dripping_lava" => Some(Self::DrippingLava),
            "falling_lava" => Some(Self::FallingLava),
            "landing_lava" => Some(Self::LandingLava),
            "dripping_water" => Some(Self::DrippingWater),
            "falling_water" => Some(Self::FallingWater),
            "dust" => Some(Self::Dust),
            "dust_color_transition" => Some(Self::DustColorTransition),
            "effect" => Some(Self::Effect),
            "elder_guardian" => Some(Self::ElderGuardian),
            "enchanted_hit" => Some(Self::EnchantedHit),
            "enchant" => Some(Self::Enchant),
            "end_rod" => Some(Self::EndRod),
            "entity_effect" => Some(Self::EntityEffect),
            "explosion_emitter" => Some(Self::ExplosionEmitter),
            "explosion" => Some(Self::Explosion),
            "freezing" => Some(Self::Freezing),
            "gust" => Some(Self::Gust),
            "small_gust" => Some(Self::SmallGust),
            "gust_emitter_large" => Some(Self::GustEmitterLarge),
            "gust_emitter_small" => Some(Self::GustEmitterSmall),
            "sonic_boom" => Some(Self::SonicBoom),
            "falling_dust" => Some(Self::FallingDust),
            "firework" => Some(Self::Firework),
            "fishing" => Some(Self::Fishing),
            "flame" => Some(Self::Flame),
            "infested" => Some(Self::Infested),
            "cherry_leaves" => Some(Self::CherryLeaves),
            "pale_oak_leaves" => Some(Self::PaleOakLeaves),
            "red_poplar_leaves" => Some(Self::RedPoplarLeaves),
            "orange_poplar_leaves" => Some(Self::OrangePoplarLeaves),
            "yellow_poplar_leaves" => Some(Self::YellowPoplarLeaves),
            "tinted_leaves" => Some(Self::TintedLeaves),
            "sculk_soul" => Some(Self::SculkSoul),
            "sculk_charge" => Some(Self::SculkCharge),
            "sculk_charge_pop" => Some(Self::SculkChargePop),
            "soul_fire_flame" => Some(Self::SoulFireFlame),
            "soul" => Some(Self::Soul),
            "flash" => Some(Self::Flash),
            "happy_villager" => Some(Self::HappyVillager),
            "composter" => Some(Self::Composter),
            "heart" => Some(Self::Heart),
            "instant_effect" => Some(Self::InstantEffect),
            "item" => Some(Self::Item),
            "vibration" => Some(Self::Vibration),
            "trail" => Some(Self::Trail),
            "pause_mob_growth" => Some(Self::PauseMobGrowth),
            "reset_mob_growth" => Some(Self::ResetMobGrowth),
            "item_slime" => Some(Self::ItemSlime),
            "item_cobweb" => Some(Self::ItemCobweb),
            "large_smoke" => Some(Self::LargeSmoke),
            "lava" => Some(Self::Lava),
            "mycelium" => Some(Self::Mycelium),
            "note" => Some(Self::Note),
            "poof" => Some(Self::Poof),
            "portal" => Some(Self::Portal),
            "rain" => Some(Self::Rain),
            "smoke" => Some(Self::Smoke),
            "white_smoke" => Some(Self::WhiteSmoke),
            "sneeze" => Some(Self::Sneeze),
            "spit" => Some(Self::Spit),
            "squid_ink" => Some(Self::SquidInk),
            "sweep_attack" => Some(Self::SweepAttack),
            "totem_of_undying" => Some(Self::TotemOfUndying),
            "underwater" => Some(Self::Underwater),
            "splash" => Some(Self::Splash),
            "witch" => Some(Self::Witch),
            "bubble_pop" => Some(Self::BubblePop),
            "current_down" => Some(Self::CurrentDown),
            "bubble_column_up" => Some(Self::BubbleColumnUp),
            "nautilus" => Some(Self::Nautilus),
            "dolphin" => Some(Self::Dolphin),
            "campfire_cosy_smoke" => Some(Self::CampfireCosySmoke),
            "campfire_signal_smoke" => Some(Self::CampfireSignalSmoke),
            "dripping_honey" => Some(Self::DrippingHoney),
            "falling_honey" => Some(Self::FallingHoney),
            "landing_honey" => Some(Self::LandingHoney),
            "falling_nectar" => Some(Self::FallingNectar),
            "falling_spore_blossom" => Some(Self::FallingSporeBlossom),
            "ash" => Some(Self::Ash),
            "crimson_spore" => Some(Self::CrimsonSpore),
            "warped_spore" => Some(Self::WarpedSpore),
            "spore_blossom_air" => Some(Self::SporeBlossomAir),
            "dripping_obsidian_tear" => Some(Self::DrippingObsidianTear),
            "falling_obsidian_tear" => Some(Self::FallingObsidianTear),
            "landing_obsidian_tear" => Some(Self::LandingObsidianTear),
            "reverse_portal" => Some(Self::ReversePortal),
            "white_ash" => Some(Self::WhiteAsh),
            "small_flame" => Some(Self::SmallFlame),
            "snowflake" => Some(Self::Snowflake),
            "dripping_dripstone_lava" => Some(Self::DrippingDripstoneLava),
            "falling_dripstone_lava" => Some(Self::FallingDripstoneLava),
            "dripping_dripstone_water" => Some(Self::DrippingDripstoneWater),
            "falling_dripstone_water" => Some(Self::FallingDripstoneWater),
            "glow_squid_ink" => Some(Self::GlowSquidInk),
            "glow" => Some(Self::Glow),
            "wax_on" => Some(Self::WaxOn),
            "wax_off" => Some(Self::WaxOff),
            "electric_spark" => Some(Self::ElectricSpark),
            "scrape" => Some(Self::Scrape),
            "shriek" => Some(Self::Shriek),
            "egg_crack" => Some(Self::EggCrack),
            "dust_plume" => Some(Self::DustPlume),
            "trial_spawner_detection" => Some(Self::TrialSpawnerDetection),
            "trial_spawner_detection_ominous" => Some(Self::TrialSpawnerDetectionOminous),
            "vault_connection" => Some(Self::VaultConnection),
            "dust_pillar" => Some(Self::DustPillar),
            "ominous_spawning" => Some(Self::OminousSpawning),
            "raid_omen" => Some(Self::RaidOmen),
            "trial_omen" => Some(Self::TrialOmen),
            "block_crumble" => Some(Self::BlockCrumble),
            "firefly" => Some(Self::Firefly),
            "sulfur_cube_goo" => Some(Self::SulfurCubeGoo),
            _ => None,
        }
    }
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub const fn to_name(&self) -> &'static str {
        match self {
            Self::AngryVillager => "angry_villager",
            Self::Block => "block",
            Self::BlockMarker => "block_marker",
            Self::Bubble => "bubble",
            Self::SulfurBubbles => "sulfur_bubbles",
            Self::NoxiousGas => "noxious_gas",
            Self::NoxiousGasCloud => "noxious_gas_cloud",
            Self::Geyser => "geyser",
            Self::GeyserBase => "geyser_base",
            Self::GeyserPoof => "geyser_poof",
            Self::GeyserPlume => "geyser_plume",
            Self::Cloud => "cloud",
            Self::CopperFireFlame => "copper_fire_flame",
            Self::Crit => "crit",
            Self::DamageIndicator => "damage_indicator",
            Self::DragonBreath => "dragon_breath",
            Self::DrippingLava => "dripping_lava",
            Self::FallingLava => "falling_lava",
            Self::LandingLava => "landing_lava",
            Self::DrippingWater => "dripping_water",
            Self::FallingWater => "falling_water",
            Self::Dust => "dust",
            Self::DustColorTransition => "dust_color_transition",
            Self::Effect => "effect",
            Self::ElderGuardian => "elder_guardian",
            Self::EnchantedHit => "enchanted_hit",
            Self::Enchant => "enchant",
            Self::EndRod => "end_rod",
            Self::EntityEffect => "entity_effect",
            Self::ExplosionEmitter => "explosion_emitter",
            Self::Explosion => "explosion",
            Self::Freezing => "freezing",
            Self::Gust => "gust",
            Self::SmallGust => "small_gust",
            Self::GustEmitterLarge => "gust_emitter_large",
            Self::GustEmitterSmall => "gust_emitter_small",
            Self::SonicBoom => "sonic_boom",
            Self::FallingDust => "falling_dust",
            Self::Firework => "firework",
            Self::Fishing => "fishing",
            Self::Flame => "flame",
            Self::Infested => "infested",
            Self::CherryLeaves => "cherry_leaves",
            Self::PaleOakLeaves => "pale_oak_leaves",
            Self::RedPoplarLeaves => "red_poplar_leaves",
            Self::OrangePoplarLeaves => "orange_poplar_leaves",
            Self::YellowPoplarLeaves => "yellow_poplar_leaves",
            Self::TintedLeaves => "tinted_leaves",
            Self::SculkSoul => "sculk_soul",
            Self::SculkCharge => "sculk_charge",
            Self::SculkChargePop => "sculk_charge_pop",
            Self::SoulFireFlame => "soul_fire_flame",
            Self::Soul => "soul",
            Self::Flash => "flash",
            Self::HappyVillager => "happy_villager",
            Self::Composter => "composter",
            Self::Heart => "heart",
            Self::InstantEffect => "instant_effect",
            Self::Item => "item",
            Self::Vibration => "vibration",
            Self::Trail => "trail",
            Self::PauseMobGrowth => "pause_mob_growth",
            Self::ResetMobGrowth => "reset_mob_growth",
            Self::ItemSlime => "item_slime",
            Self::ItemCobweb => "item_cobweb",
            Self::LargeSmoke => "large_smoke",
            Self::Lava => "lava",
            Self::Mycelium => "mycelium",
            Self::Note => "note",
            Self::Poof => "poof",
            Self::Portal => "portal",
            Self::Rain => "rain",
            Self::Smoke => "smoke",
            Self::WhiteSmoke => "white_smoke",
            Self::Sneeze => "sneeze",
            Self::Spit => "spit",
            Self::SquidInk => "squid_ink",
            Self::SweepAttack => "sweep_attack",
            Self::TotemOfUndying => "totem_of_undying",
            Self::Underwater => "underwater",
            Self::Splash => "splash",
            Self::Witch => "witch",
            Self::BubblePop => "bubble_pop",
            Self::CurrentDown => "current_down",
            Self::BubbleColumnUp => "bubble_column_up",
            Self::Nautilus => "nautilus",
            Self::Dolphin => "dolphin",
            Self::CampfireCosySmoke => "campfire_cosy_smoke",
            Self::CampfireSignalSmoke => "campfire_signal_smoke",
            Self::DrippingHoney => "dripping_honey",
            Self::FallingHoney => "falling_honey",
            Self::LandingHoney => "landing_honey",
            Self::FallingNectar => "falling_nectar",
            Self::FallingSporeBlossom => "falling_spore_blossom",
            Self::Ash => "ash",
            Self::CrimsonSpore => "crimson_spore",
            Self::WarpedSpore => "warped_spore",
            Self::SporeBlossomAir => "spore_blossom_air",
            Self::DrippingObsidianTear => "dripping_obsidian_tear",
            Self::FallingObsidianTear => "falling_obsidian_tear",
            Self::LandingObsidianTear => "landing_obsidian_tear",
            Self::ReversePortal => "reverse_portal",
            Self::WhiteAsh => "white_ash",
            Self::SmallFlame => "small_flame",
            Self::Snowflake => "snowflake",
            Self::DrippingDripstoneLava => "dripping_dripstone_lava",
            Self::FallingDripstoneLava => "falling_dripstone_lava",
            Self::DrippingDripstoneWater => "dripping_dripstone_water",
            Self::FallingDripstoneWater => "falling_dripstone_water",
            Self::GlowSquidInk => "glow_squid_ink",
            Self::Glow => "glow",
            Self::WaxOn => "wax_on",
            Self::WaxOff => "wax_off",
            Self::ElectricSpark => "electric_spark",
            Self::Scrape => "scrape",
            Self::Shriek => "shriek",
            Self::EggCrack => "egg_crack",
            Self::DustPlume => "dust_plume",
            Self::TrialSpawnerDetection => "trial_spawner_detection",
            Self::TrialSpawnerDetectionOminous => "trial_spawner_detection_ominous",
            Self::VaultConnection => "vault_connection",
            Self::DustPillar => "dust_pillar",
            Self::OminousSpawning => "ominous_spawning",
            Self::RaidOmen => "raid_omen",
            Self::TrialOmen => "trial_omen",
            Self::BlockCrumble => "block_crumble",
            Self::Firefly => "firefly",
            Self::SulfurCubeGoo => "sulfur_cube_goo",
        }
    }
    #[doc = r" Try to parse a `Particle` from an ID."]
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub const fn from_id(id: u16) -> Option<Self> {
        match id {
            0u16 => Some(Self::AngryVillager),
            1u16 => Some(Self::Block),
            2u16 => Some(Self::BlockMarker),
            3u16 => Some(Self::Bubble),
            4u16 => Some(Self::SulfurBubbles),
            5u16 => Some(Self::NoxiousGas),
            6u16 => Some(Self::NoxiousGasCloud),
            7u16 => Some(Self::Geyser),
            8u16 => Some(Self::GeyserBase),
            9u16 => Some(Self::GeyserPoof),
            10u16 => Some(Self::GeyserPlume),
            11u16 => Some(Self::Cloud),
            12u16 => Some(Self::CopperFireFlame),
            13u16 => Some(Self::Crit),
            14u16 => Some(Self::DamageIndicator),
            15u16 => Some(Self::DragonBreath),
            16u16 => Some(Self::DrippingLava),
            17u16 => Some(Self::FallingLava),
            18u16 => Some(Self::LandingLava),
            19u16 => Some(Self::DrippingWater),
            20u16 => Some(Self::FallingWater),
            21u16 => Some(Self::Dust),
            22u16 => Some(Self::DustColorTransition),
            23u16 => Some(Self::Effect),
            24u16 => Some(Self::ElderGuardian),
            25u16 => Some(Self::EnchantedHit),
            26u16 => Some(Self::Enchant),
            27u16 => Some(Self::EndRod),
            28u16 => Some(Self::EntityEffect),
            29u16 => Some(Self::ExplosionEmitter),
            30u16 => Some(Self::Explosion),
            31u16 => Some(Self::Freezing),
            32u16 => Some(Self::Gust),
            33u16 => Some(Self::SmallGust),
            34u16 => Some(Self::GustEmitterLarge),
            35u16 => Some(Self::GustEmitterSmall),
            36u16 => Some(Self::SonicBoom),
            37u16 => Some(Self::FallingDust),
            38u16 => Some(Self::Firework),
            39u16 => Some(Self::Fishing),
            40u16 => Some(Self::Flame),
            41u16 => Some(Self::Infested),
            42u16 => Some(Self::CherryLeaves),
            43u16 => Some(Self::PaleOakLeaves),
            44u16 => Some(Self::RedPoplarLeaves),
            45u16 => Some(Self::OrangePoplarLeaves),
            46u16 => Some(Self::YellowPoplarLeaves),
            47u16 => Some(Self::TintedLeaves),
            48u16 => Some(Self::SculkSoul),
            49u16 => Some(Self::SculkCharge),
            50u16 => Some(Self::SculkChargePop),
            51u16 => Some(Self::SoulFireFlame),
            52u16 => Some(Self::Soul),
            53u16 => Some(Self::Flash),
            54u16 => Some(Self::HappyVillager),
            55u16 => Some(Self::Composter),
            56u16 => Some(Self::Heart),
            57u16 => Some(Self::InstantEffect),
            58u16 => Some(Self::Item),
            59u16 => Some(Self::Vibration),
            60u16 => Some(Self::Trail),
            61u16 => Some(Self::PauseMobGrowth),
            62u16 => Some(Self::ResetMobGrowth),
            63u16 => Some(Self::ItemSlime),
            64u16 => Some(Self::ItemCobweb),
            65u16 => Some(Self::LargeSmoke),
            66u16 => Some(Self::Lava),
            67u16 => Some(Self::Mycelium),
            68u16 => Some(Self::Note),
            69u16 => Some(Self::Poof),
            70u16 => Some(Self::Portal),
            71u16 => Some(Self::Rain),
            72u16 => Some(Self::Smoke),
            73u16 => Some(Self::WhiteSmoke),
            74u16 => Some(Self::Sneeze),
            75u16 => Some(Self::Spit),
            76u16 => Some(Self::SquidInk),
            77u16 => Some(Self::SweepAttack),
            78u16 => Some(Self::TotemOfUndying),
            79u16 => Some(Self::Underwater),
            80u16 => Some(Self::Splash),
            81u16 => Some(Self::Witch),
            82u16 => Some(Self::BubblePop),
            83u16 => Some(Self::CurrentDown),
            84u16 => Some(Self::BubbleColumnUp),
            85u16 => Some(Self::Nautilus),
            86u16 => Some(Self::Dolphin),
            87u16 => Some(Self::CampfireCosySmoke),
            88u16 => Some(Self::CampfireSignalSmoke),
            89u16 => Some(Self::DrippingHoney),
            90u16 => Some(Self::FallingHoney),
            91u16 => Some(Self::LandingHoney),
            92u16 => Some(Self::FallingNectar),
            93u16 => Some(Self::FallingSporeBlossom),
            94u16 => Some(Self::Ash),
            95u16 => Some(Self::CrimsonSpore),
            96u16 => Some(Self::WarpedSpore),
            97u16 => Some(Self::SporeBlossomAir),
            98u16 => Some(Self::DrippingObsidianTear),
            99u16 => Some(Self::FallingObsidianTear),
            100u16 => Some(Self::LandingObsidianTear),
            101u16 => Some(Self::ReversePortal),
            102u16 => Some(Self::WhiteAsh),
            103u16 => Some(Self::SmallFlame),
            104u16 => Some(Self::Snowflake),
            105u16 => Some(Self::DrippingDripstoneLava),
            106u16 => Some(Self::FallingDripstoneLava),
            107u16 => Some(Self::DrippingDripstoneWater),
            108u16 => Some(Self::FallingDripstoneWater),
            109u16 => Some(Self::GlowSquidInk),
            110u16 => Some(Self::Glow),
            111u16 => Some(Self::WaxOn),
            112u16 => Some(Self::WaxOff),
            113u16 => Some(Self::ElectricSpark),
            114u16 => Some(Self::Scrape),
            115u16 => Some(Self::Shriek),
            116u16 => Some(Self::EggCrack),
            117u16 => Some(Self::DustPlume),
            118u16 => Some(Self::TrialSpawnerDetection),
            119u16 => Some(Self::TrialSpawnerDetectionOminous),
            120u16 => Some(Self::VaultConnection),
            121u16 => Some(Self::DustPillar),
            122u16 => Some(Self::OminousSpawning),
            123u16 => Some(Self::RaidOmen),
            124u16 => Some(Self::TrialOmen),
            125u16 => Some(Self::BlockCrumble),
            126u16 => Some(Self::Firefly),
            127u16 => Some(Self::SulfurCubeGoo),
            _ => None,
        }
    }
    #[must_use]
    pub const fn to_id(&self) -> u16 {
        *self as u16
    }
}
