use super::super::memory::{MemoryModuleId, MemoryStatus, types};
use super::OneShot;
use crate::entity::ai::brain::VetoBackoff;
use crate::entity::ai::brain::sensing::DEFAULT_SCAN_RATE;
use crate::plugin::api::events::entity::entity_target::TargetReason;

#[must_use]
pub fn create(pacifying_memory: MemoryModuleId, pacify_duration: i32) -> OneShot {
    let mut backoff = VetoBackoff::default();
    OneShot::new(
        "BecomePassiveIfMemoryPresent",
        vec![
            (types::ATTACK_TARGET.id(), MemoryStatus::Registered),
            (types::PACIFIED.id(), MemoryStatus::ValueAbsent),
            (pacifying_memory, MemoryStatus::ValuePresent),
        ],
        move |tick| {
            tick.defer_drop_attack_target(
                TargetReason::ForgotTarget,
                &mut backoff,
                DEFAULT_SCAN_RATE,
                move |state| {
                    state.set_with_expiry(types::PACIFIED, true, i64::from(pacify_duration));
                },
            )
        },
    )
}
