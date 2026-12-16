//! The API v0.2 types whose shape differs from v0.3's, all because they hold a registry enum
//! where v0.3 holds a registry id, plus `block-flags`, which v0.3 extended.

use serde::Deserialize;
use wasmtime::component::{ComponentType, Lift, Lower, Resource};

use crate::bindings::v0_2::pumpkin::plugin::{
    attributes::Attribute, damage_types::DamageType, data_components::DataComponent,
    screens::Screen,
};
use crate::pumpkin::plugin::{
    attributes::AttributeModifier,
    common::{BlockPos, ClickType},
    enchantments::AttributeModifierSlot,
    item_stack::ItemStack,
    player::Player,
    world::World,
};

#[derive(ComponentType, Lift, Lower, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[component(enum)]
#[repr(u8)]
pub enum Enchantment {
    #[component(name = "aqua-affinity")]
    AquaAffinity,
    #[component(name = "bane-of-arthropods")]
    BaneOfArthropods,
    #[component(name = "binding-curse")]
    BindingCurse,
    #[component(name = "blast-protection")]
    BlastProtection,
    #[component(name = "breach")]
    Breach,
    #[component(name = "channeling")]
    Channeling,
    #[component(name = "density")]
    Density,
    #[component(name = "depth-strider")]
    DepthStrider,
    #[component(name = "efficiency")]
    Efficiency,
    #[component(name = "feather-falling")]
    FeatherFalling,
    #[component(name = "fire-aspect")]
    FireAspect,
    #[component(name = "fire-protection")]
    FireProtection,
    #[component(name = "flame")]
    Flame,
    #[component(name = "fortune")]
    Fortune,
    #[component(name = "frost-walker")]
    FrostWalker,
    #[component(name = "impaling")]
    Impaling,
    #[component(name = "infinity")]
    Infinity,
    #[component(name = "knockback")]
    Knockback,
    #[component(name = "looting")]
    Looting,
    #[component(name = "loyalty")]
    Loyalty,
    #[component(name = "luck-of-the-sea")]
    LuckOfTheSea,
    #[component(name = "lunge")]
    Lunge,
    #[component(name = "lure")]
    Lure,
    #[component(name = "mending")]
    Mending,
    #[component(name = "multishot")]
    Multishot,
    #[component(name = "piercing")]
    Piercing,
    #[component(name = "power")]
    Power,
    #[component(name = "projectile-protection")]
    ProjectileProtection,
    #[component(name = "protection")]
    Protection,
    #[component(name = "punch")]
    Punch,
    #[component(name = "quick-charge")]
    QuickCharge,
    #[component(name = "respiration")]
    Respiration,
    #[component(name = "riptide")]
    Riptide,
    #[component(name = "sharpness")]
    Sharpness,
    #[component(name = "silk-touch")]
    SilkTouch,
    #[component(name = "smite")]
    Smite,
    #[component(name = "soul-speed")]
    SoulSpeed,
    #[component(name = "sweeping-edge")]
    SweepingEdge,
    #[component(name = "swift-sneak")]
    SwiftSneak,
    #[component(name = "thorns")]
    Thorns,
    #[component(name = "unbreaking")]
    Unbreaking,
    #[component(name = "vanishing-curse")]
    VanishingCurse,
    #[component(name = "wind-burst")]
    WindBurst,
}

wasmtime::component::flags! {
    BlockFlags {
        #[component(name = "notify-neighbors")]
        const NOTIFY_NEIGHBORS;
        #[component(name = "notify-listeners")]
        const NOTIFY_LISTENERS;
        #[component(name = "force-state")]
        const FORCE_STATE;
        #[component(name = "skip-drops")]
        const SKIP_DROPS;
        #[component(name = "moved")]
        const MOVED;
        #[component(name = "skip-redstone-wire-state-replacement")]
        const SKIP_REDSTONE_WIRE_STATE_REPLACEMENT;
        #[component(name = "skip-block-entity-replaced-callback")]
        const SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
        #[component(name = "skip-block-added-callback")]
        const SKIP_BLOCK_ADDED_CALLBACK;
    }
}

/// `enchantment-value`, which `item-stack` and `event` both define with this shape.
#[derive(ComponentType, Lift, Lower, Clone, Copy, Debug)]
#[component(record)]
pub struct EnchantmentValue {
    pub enchantment: Enchantment,
    pub level: u32,
}

#[derive(ComponentType, Lift, Lower, Clone, Debug)]
#[component(record)]
pub struct ItemAttributeModifier {
    pub attribute: Attribute,
    pub modifier: AttributeModifier,
    pub slot: AttributeModifierSlot,
}

#[derive(ComponentType, Lift, Lower, Clone, Debug)]
#[component(record)]
pub struct DataComponentValue {
    pub component: DataComponent,
    pub value: Vec<u8>,
}

#[derive(ComponentType, Lift, Lower)]
#[component(record)]
pub struct EnchantItemEvent {
    pub player: Resource<Player>,
    pub item: Resource<ItemStack>,
    pub option: i32,
    pub cost: i32,
    #[component(name = "enchantments-to-add")]
    pub enchantments_to_add: Vec<EnchantmentValue>,
    pub cancelled: bool,
}

#[derive(ComponentType, Lift, Lower)]
#[component(record)]
pub struct EntityDamageEvent {
    #[component(name = "target-world")]
    pub target_world: Resource<World>,
    #[component(name = "entity-id")]
    pub entity_id: i32,
    pub damage: f32,
    #[component(name = "damage-type")]
    pub damage_type: DamageType,
    pub cancelled: bool,
}

#[derive(ComponentType, Lift, Lower)]
#[component(record)]
pub struct InventoryClickEvent {
    pub player: Resource<Player>,
    #[component(name = "window-type")]
    pub window_type: Option<Screen>,
    #[component(name = "click-type")]
    pub click_type: ClickType,
    pub slot: i16,
    #[component(name = "raw-slot")]
    pub raw_slot: i16,
    #[component(name = "clicked-item")]
    pub clicked_item: Option<Resource<ItemStack>>,
    pub cursor: Option<Resource<ItemStack>>,
    #[component(name = "hotbar-button")]
    pub hotbar_button: i32,
    pub cancelled: bool,
}

#[derive(ComponentType, Lift, Lower)]
#[component(record)]
pub struct InventoryCloseEvent {
    pub player: Resource<Player>,
    #[component(name = "window-type")]
    pub window_type: Option<Screen>,
}

#[derive(ComponentType, Lift, Lower)]
#[component(record)]
pub struct InventoryOpenEvent {
    #[component(name = "target-world")]
    pub target_world: Resource<World>,
    pub player: Resource<Player>,
    #[component(name = "block-pos")]
    pub block_pos: Option<BlockPos>,
    #[component(name = "window-type")]
    pub window_type: Option<Screen>,
    pub cancelled: bool,
}
