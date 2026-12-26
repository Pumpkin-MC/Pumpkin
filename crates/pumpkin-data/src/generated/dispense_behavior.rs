/* This file is generated. Do not edit manually. */
use crate::sound::Sound;
use pumpkin_util::math::float_provider::{
    ConstantFloatProvider, FloatProvider, NormalFloatProvider, TrapezoidFloatProvider,
    UniformFloatProvider,
};
pub struct DispenseSound {
    pub sound: Sound,
    pub volume: FloatProvider,
    pub pitch: FloatProvider,
}
pub struct ShootProjectile {
    pub offset: [f64; 3],
    pub scale: f64,
    pub uncertainty: f32,
    pub power: f32,
    pub sound: Option<DispenseSound>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DispenseBehaviorKind {
    #[doc = "`minecraft:brush_armadillo`"]
    BrushArmadillo,
    #[doc = "`minecraft:charge_respawn_anchor`"]
    ChargeRespawnAnchor,
    #[doc = "`minecraft:convert_to_mud`"]
    ConvertToMud,
    #[doc = "`minecraft:drop_item`"]
    DropItem,
    #[doc = "`minecraft:empty_bucket`"]
    EmptyBucket,
    #[doc = "`minecraft:equip`"]
    Equip,
    #[doc = "`minecraft:equip_chest`"]
    EquipChest,
    #[doc = "`minecraft:equip_sulfur_cube`"]
    EquipSulfurCube,
    #[doc = "`minecraft:fill_bottle`"]
    FillBottle,
    #[doc = "`minecraft:fill_bucket`"]
    FillBucket,
    #[doc = "`minecraft:grow_plant`"]
    GrowPlant,
    #[doc = "`minecraft:ignite`"]
    Ignite,
    #[doc = "`minecraft:insert_into_container`"]
    InsertIntoContainer,
    #[doc = "`minecraft:place_armor_stand`"]
    PlaceArmorStand,
    #[doc = "`minecraft:place_block`"]
    PlaceBlock,
    #[doc = "`minecraft:place_boat`"]
    PlaceBoat,
    #[doc = "`minecraft:place_minecart`"]
    PlaceMinecart,
    #[doc = "`minecraft:shear`"]
    Shear,
    #[doc = "`minecraft:shoot_projectile`"]
    ShootProjectile,
    #[doc = "`minecraft:spawn_golem_from_carved_pumpkin`"]
    SpawnGolemFromCarvedPumpkin,
    #[doc = "`minecraft:spawn_mob`"]
    SpawnMob,
    #[doc = "`minecraft:spawn_tnt`"]
    SpawnTnt,
    #[doc = "`minecraft:spawn_wither_from_wither_skeleton_skull`"]
    SpawnWitherFromWitherSkeletonSkull,
    #[doc = "`minecraft:transform_block`"]
    TransformBlock,
}
#[must_use]
pub fn behavior_kinds(key: &str) -> Option<&'static [DispenseBehaviorKind]> {
    match key {
        "minecraft:armor_stand" | "armor_stand" => Some(&[DispenseBehaviorKind::PlaceArmorStand]),
        "minecraft:boat" | "boat" => Some(&[
            DispenseBehaviorKind::PlaceBoat,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:bone_meal" | "bone_meal" => Some(&[DispenseBehaviorKind::GrowPlant]),
        "minecraft:brush" | "brush" => Some(&[DispenseBehaviorKind::BrushArmadillo]),
        "minecraft:carved_pumpkin" | "carved_pumpkin" => Some(&[
            DispenseBehaviorKind::SpawnGolemFromCarvedPumpkin,
            DispenseBehaviorKind::EquipSulfurCube,
            DispenseBehaviorKind::Equip,
        ]),
        "minecraft:chest" | "chest" => Some(&[
            DispenseBehaviorKind::EquipChest,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:default" | "default" => Some(&[
            DispenseBehaviorKind::EquipSulfurCube,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:default_projectile" | "default_projectile" => {
            Some(&[DispenseBehaviorKind::ShootProjectile])
        }
        "minecraft:dropper" | "dropper" => Some(&[
            DispenseBehaviorKind::InsertIntoContainer,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:empty_bucket" | "empty_bucket" => Some(&[
            DispenseBehaviorKind::FillBucket,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:equipment" | "equipment" => {
            Some(&[DispenseBehaviorKind::Equip, DispenseBehaviorKind::DropItem])
        }
        "minecraft:filled_bucket" | "filled_bucket" => Some(&[
            DispenseBehaviorKind::EmptyBucket,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:fire_charge" | "fire_charge" => Some(&[DispenseBehaviorKind::ShootProjectile]),
        "minecraft:firework_rocket" | "firework_rocket" => {
            Some(&[DispenseBehaviorKind::ShootProjectile])
        }
        "minecraft:flint_and_steel" | "flint_and_steel" => Some(&[DispenseBehaviorKind::Ignite]),
        "minecraft:glass_bottle" | "glass_bottle" => Some(&[
            DispenseBehaviorKind::FillBottle,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:glowstone" | "glowstone" => Some(&[
            DispenseBehaviorKind::ChargeRespawnAnchor,
            DispenseBehaviorKind::EquipSulfurCube,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:honeycomb" | "honeycomb" => Some(&[
            DispenseBehaviorKind::TransformBlock,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:minecart" | "minecart" => Some(&[
            DispenseBehaviorKind::PlaceMinecart,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:potion" | "potion" => Some(&[
            DispenseBehaviorKind::ConvertToMud,
            DispenseBehaviorKind::DropItem,
        ]),
        "minecraft:shears" | "shears" => Some(&[DispenseBehaviorKind::Shear]),
        "minecraft:shulker_box" | "shulker_box" => Some(&[DispenseBehaviorKind::PlaceBlock]),
        "minecraft:spawn_egg" | "spawn_egg" => Some(&[DispenseBehaviorKind::SpawnMob]),
        "minecraft:thrown_potion" | "thrown_potion" => {
            Some(&[DispenseBehaviorKind::ShootProjectile])
        }
        "minecraft:tnt" | "tnt" => Some(&[
            DispenseBehaviorKind::EquipSulfurCube,
            DispenseBehaviorKind::SpawnTnt,
        ]),
        "minecraft:wind_charge" | "wind_charge" => Some(&[DispenseBehaviorKind::ShootProjectile]),
        "minecraft:wither_skeleton_skull" | "wither_skeleton_skull" => Some(&[
            DispenseBehaviorKind::SpawnWitherFromWitherSkeletonSkull,
            DispenseBehaviorKind::Equip,
        ]),
        _ => None,
    }
}
pub static DEFAULT_PROJECTILE: ShootProjectile = ShootProjectile {
    offset: [0f64, 0.1f64, 0f64],
    scale: 0.699999988079071f64,
    uncertainty: 6f32,
    power: 1.1f32,
    sound: None,
};
pub static FIRE_CHARGE: ShootProjectile = ShootProjectile {
    offset: [0f64, 0f64, 0f64],
    scale: 1f64,
    uncertainty: 6.6666665f32,
    power: 1f32,
    sound: Some(DispenseSound {
        sound: Sound::EntityBlazeShoot,
        volume: FloatProvider::Constant(2f32),
        pitch: FloatProvider::Object(NormalFloatProvider::Trapezoid(TrapezoidFloatProvider::new(
            0.8f32, 1.2f32, 0f32,
        ))),
    }),
};
pub static FIREWORK_ROCKET: ShootProjectile = ShootProjectile {
    offset: [0f64, 0f64, 0f64],
    scale: 0.5000099999997474f64,
    uncertainty: 1f32,
    power: 0.5f32,
    sound: Some(DispenseSound {
        sound: Sound::EntityFireworkRocketShoot,
        volume: FloatProvider::Constant(1f32),
        pitch: FloatProvider::Constant(1.2f32),
    }),
};
pub static THROWN_POTION: ShootProjectile = ShootProjectile {
    offset: [0f64, 0.1f64, 0f64],
    scale: 0.699999988079071f64,
    uncertainty: 3f32,
    power: 1.375f32,
    sound: None,
};
pub static WIND_CHARGE: ShootProjectile = ShootProjectile {
    offset: [0f64, 0f64, 0f64],
    scale: 1f64,
    uncertainty: 6.6666665f32,
    power: 1f32,
    sound: Some(DispenseSound {
        sound: Sound::EntityWindChargeThrow,
        volume: FloatProvider::Constant(0.5f32),
        pitch: FloatProvider::Object(NormalFloatProvider::Uniform(UniformFloatProvider::new(
            0.33333334f32,
            0.5f32,
        ))),
    }),
};
#[must_use]
pub fn shoot_projectile(key: &str) -> Option<&'static ShootProjectile> {
    match key {
        "minecraft:default_projectile" | "default_projectile" => Some(&DEFAULT_PROJECTILE),
        "minecraft:fire_charge" | "fire_charge" => Some(&FIRE_CHARGE),
        "minecraft:firework_rocket" | "firework_rocket" => Some(&FIREWORK_ROCKET),
        "minecraft:thrown_potion" | "thrown_potion" => Some(&THROWN_POTION),
        "minecraft:wind_charge" | "wind_charge" => Some(&WIND_CHARGE),
        _ => None,
    }
}
