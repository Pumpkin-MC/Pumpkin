//! Conversion between API v0.2 values and their v0.3 counterparts.

use wasmtime::component::Resource;

use super::{
    BlockFlags, DataComponentValue, EnchantItemEvent, EnchantmentValue, EntityDamageEvent,
    InventoryClickEvent, InventoryCloseEvent, InventoryOpenEvent, ItemAttributeModifier,
};
use crate::pumpkin::plugin::{
    attributes::AttributeModifier,
    common::{BlockPos, ClickType, Position},
    enchantments::AttributeModifierSlot,
    event as event_v0_3,
    game_rules::GameRuleValue,
    item_stack as item_stack_v0_3,
    sounds::SoundCategory,
    uuid::Uuid,
    world::{self as world_v0_3, Block},
};

/// A v0.2 value and the v0.3 value it stands for.
pub trait Uplift: Sized {
    type V0_3;

    /// The v0.3 value, or an error for a value v0.3 can't express.
    fn raise(self) -> wasmtime::Result<Self::V0_3>;

    /// The v0.2 value, or an error for a value v0.2 can't express, such as a registry entry
    /// added after v0.2.
    fn lower(value: Self::V0_3) -> wasmtime::Result<Self>;
}

/// Types v0.2 shares with v0.3 unchanged.
macro_rules! same {
    ($($ty:ty),* $(,)?) => {$(
        impl Uplift for $ty {
            type V0_3 = Self;

            fn raise(self) -> wasmtime::Result<Self> {
                Ok(self)
            }

            fn lower(value: Self) -> wasmtime::Result<Self> {
                Ok(value)
            }
        }
    )*};
}

same!(
    (),
    bool,
    u8,
    u16,
    u32,
    i16,
    i32,
    i64,
    f32,
    f64,
    String,
    AttributeModifier,
    AttributeModifierSlot,
    Block,
    BlockPos,
    ClickType,
    GameRuleValue,
    Position,
    SoundCategory,
    Uuid,
);

impl<T: 'static> Uplift for Resource<T> {
    type V0_3 = Self;

    fn raise(self) -> wasmtime::Result<Self> {
        Ok(self)
    }

    fn lower(value: Self) -> wasmtime::Result<Self> {
        Ok(value)
    }
}

impl<T: Uplift> Uplift for Option<T> {
    type V0_3 = Option<T::V0_3>;

    fn raise(self) -> wasmtime::Result<Self::V0_3> {
        self.map(T::raise).transpose()
    }

    fn lower(value: Self::V0_3) -> wasmtime::Result<Self> {
        value.map(T::lower).transpose()
    }
}

impl<T: Uplift> Uplift for Result<T, ()> {
    type V0_3 = Result<T::V0_3, ()>;

    fn raise(self) -> wasmtime::Result<Self::V0_3> {
        Ok(match self {
            Ok(value) => Ok(value.raise()?),
            Err(()) => Err(()),
        })
    }

    fn lower(value: Self::V0_3) -> wasmtime::Result<Self> {
        Ok(match value {
            Ok(value) => Ok(T::lower(value)?),
            Err(()) => Err(()),
        })
    }
}

impl<T: Uplift> Uplift for Vec<T> {
    type V0_3 = Vec<T::V0_3>;

    fn raise(self) -> wasmtime::Result<Self::V0_3> {
        self.into_iter().map(T::raise).collect()
    }

    /// Leaves out the elements v0.2 can't express, so a list a plugin reads still shows the rest.
    fn lower(value: Self::V0_3) -> wasmtime::Result<Self> {
        Ok(value
            .into_iter()
            .filter_map(|value| T::lower(value).ok())
            .collect())
    }
}

/// Records whose v0.2 and v0.3 shapes have the same fields, some of them of a converted type.
macro_rules! records {
    ($($ty:ident => $($v0_3:ident)::+ { $($field:ident),* $(,)? }),* $(,)?) => {$(
        impl Uplift for $ty {
            type V0_3 = $($v0_3)::+;

            fn raise(self) -> wasmtime::Result<Self::V0_3> {
                Ok($($v0_3)::+ { $($field: self.$field.raise()?),* })
            }

            fn lower(value: Self::V0_3) -> wasmtime::Result<Self> {
                Ok(Self { $($field: Uplift::lower(value.$field)?),* })
            }
        }
    )*};
}

records! {
    EnchantmentValue => item_stack_v0_3::EnchantmentValue { enchantment, level },
    ItemAttributeModifier => item_stack_v0_3::ItemAttributeModifier { attribute, modifier, slot },
    DataComponentValue => item_stack_v0_3::DataComponentValue { component, value },
    EntityDamageEvent => event_v0_3::EntityDamageEvent {
        target_world, entity_id, damage, damage_type, cancelled,
    },
    InventoryClickEvent => event_v0_3::InventoryClickEvent {
        player, window_type, click_type, slot, raw_slot, clicked_item, cursor, hotbar_button,
        cancelled,
    },
    InventoryCloseEvent => event_v0_3::InventoryCloseEvent { player, window_type },
    InventoryOpenEvent => event_v0_3::InventoryOpenEvent {
        target_world, player, block_pos, window_type, cancelled,
    },
}

// Not through `records!`: v0.3's event has its own `enchantment-value`, and a plugin hands the
// list back, so leaving out an enchantment it can't see would remove it from the event.
impl Uplift for EnchantItemEvent {
    type V0_3 = event_v0_3::EnchantItemEvent;

    fn raise(self) -> wasmtime::Result<Self::V0_3> {
        Ok(event_v0_3::EnchantItemEvent {
            player: self.player,
            item: self.item,
            option: self.option,
            cost: self.cost,
            enchantments_to_add: self
                .enchantments_to_add
                .into_iter()
                .map(|value| {
                    Ok(event_v0_3::EnchantmentValue {
                        enchantment: value.enchantment.raise()?,
                        level: value.level,
                    })
                })
                .collect::<wasmtime::Result<_>>()?,
            cancelled: self.cancelled,
        })
    }

    fn lower(value: Self::V0_3) -> wasmtime::Result<Self> {
        Ok(Self {
            player: value.player,
            item: value.item,
            option: value.option,
            cost: value.cost,
            enchantments_to_add: value
                .enchantments_to_add
                .into_iter()
                .map(|value| {
                    Ok(EnchantmentValue {
                        enchantment: Uplift::lower(value.enchantment)?,
                        level: value.level,
                    })
                })
                .collect::<wasmtime::Result<_>>()?,
            cancelled: value.cancelled,
        })
    }
}

/// v0.2's flags and v0.3's, which added `update-known-shape`.
const BLOCK_FLAGS: [(BlockFlags, world_v0_3::BlockFlags); 8] = [
    (
        BlockFlags::NOTIFY_NEIGHBORS,
        world_v0_3::BlockFlags::NOTIFY_NEIGHBORS,
    ),
    (
        BlockFlags::NOTIFY_LISTENERS,
        world_v0_3::BlockFlags::NOTIFY_LISTENERS,
    ),
    (BlockFlags::FORCE_STATE, world_v0_3::BlockFlags::FORCE_STATE),
    (BlockFlags::SKIP_DROPS, world_v0_3::BlockFlags::SKIP_DROPS),
    (BlockFlags::MOVED, world_v0_3::BlockFlags::MOVED),
    (
        BlockFlags::SKIP_REDSTONE_WIRE_STATE_REPLACEMENT,
        world_v0_3::BlockFlags::SKIP_REDSTONE_WIRE_STATE_REPLACEMENT,
    ),
    (
        BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
        world_v0_3::BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
    ),
    (
        BlockFlags::SKIP_BLOCK_ADDED_CALLBACK,
        world_v0_3::BlockFlags::SKIP_BLOCK_ADDED_CALLBACK,
    ),
];

impl Uplift for BlockFlags {
    type V0_3 = world_v0_3::BlockFlags;

    fn raise(self) -> wasmtime::Result<Self::V0_3> {
        Ok(BLOCK_FLAGS
            .iter()
            .filter(|(old, _)| self.contains(*old))
            .fold(world_v0_3::BlockFlags::empty(), |all, (_, new)| all | *new))
    }

    fn lower(value: Self::V0_3) -> wasmtime::Result<Self> {
        Ok(BLOCK_FLAGS
            .iter()
            .filter(|(_, new)| value.contains(*new))
            .fold(Self::empty(), |all, (old, _)| all | *old))
    }
}
