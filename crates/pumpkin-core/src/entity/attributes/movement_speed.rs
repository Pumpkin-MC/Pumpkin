use std::sync::atomic::Ordering;

use pumpkin_data::attributes::Attributes;

use super::{ModifierOperation, ModifierSpec};
use crate::entity::living::LivingEntity;
use crate::plugin::api::events::entity::AttributeCause;

/// Vanilla `SPEED_MODIFIER_SPRINTING`.
pub const SPRINTING_SPEED: ModifierSpec = ModifierSpec::new(
    &Attributes::MOVEMENT_SPEED,
    "minecraft:sprinting",
    0.300_000_011_920_928_96,
    ModifierOperation::AddMultipliedTotal,
);

/// Vanilla `SPEED_MODIFIER_POWDER_SNOW`, scaled by how frozen the entity is.
const POWDER_SNOW_SLOW: ModifierSpec = ModifierSpec::new(
    &Attributes::MOVEMENT_SPEED,
    "minecraft:powder_snow",
    -0.05,
    ModifierOperation::AddValue,
);

impl LivingEntity {
    pub fn set_sprinting(&self, is_sprinting: bool) {
        self.entity.set_sprinting(is_sprinting);
        self.toggle_modifier(&SPRINTING_SPEED, is_sprinting, AttributeCause::Sprint);
    }

    /// Vanilla `updateFrozenEffectMovementSpeedPenalty`: slower the more frozen.
    pub fn update_frozen_effect_movement_speed_penalty(&self) {
        // Runs every tick; the slow only depends on the frozen ticks.
        let frozen_ticks = self.entity.get_frozen_ticks();
        if self.powder_snow_slow_ticks.load(Ordering::Relaxed) == frozen_ticks {
            return;
        }
        let slow = (frozen_ticks > 0)
            .then(|| f64::from(POWDER_SNOW_SLOW.amount as f32 * self.entity.percent_frozen()));
        // The frozen ticks last asked about, approved or not: a cancelled change is asked
        // again only once the entity is more or less frozen, not on every tick.
        self.powder_snow_slow_ticks
            .store(frozen_ticks, Ordering::Relaxed);
        self.toggle_modifier_amount(&POWDER_SNOW_SLOW, slow, AttributeCause::Freeze);
    }
}
