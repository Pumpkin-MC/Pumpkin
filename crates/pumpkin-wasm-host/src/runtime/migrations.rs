//! Keeps the behaviour of older plugin APIs when the current one changes.

#![allow(
    dead_code,
    reason = "only the generated imports for older APIs use these, and they aren't loaded yet"
)]
#![expect(
    clippy::needless_pass_by_value,
    reason = "the generated imports pass owned event handles"
)]

use pumpkin_core::plugin::entity::{
    area_effect_cloud_apply::AreaEffectCloudApplyEvent, potion_splash::PotionSplashEvent,
};
use wasmtime::component::Resource;

use crate::{
    events::set_event_inner,
    pumpkin::plugin::event::{
        AreaEffectCloudApplyEvent as WitAreaEffectCloudApplyEvent, Event,
        PotionSplashEvent as WitPotionSplashEvent,
    },
    state::PluginHostState,
};

/// Plugins built for v0.2 can cancel this event but not change its targets.
pub fn v0_2_set_potion_splash(
    state: &mut PluginHostState,
    event: Resource<Event>,
    data: WitPotionSplashEvent,
) -> wasmtime::Result<Result<(), ()>> {
    set_event_inner(
        state,
        &event,
        data,
        |event: &mut PotionSplashEvent, data, _| {
            event.cancelled = data.cancelled;
            Ok(())
        },
    )
}

/// Plugins built for v0.2 can cancel this event but not change its targets.
pub fn v0_2_set_area_effect_cloud_apply(
    state: &mut PluginHostState,
    event: Resource<Event>,
    data: WitAreaEffectCloudApplyEvent,
) -> wasmtime::Result<Result<(), ()>> {
    set_event_inner(
        state,
        &event,
        data,
        |event: &mut AreaEffectCloudApplyEvent, data, _| {
            event.cancelled = data.cancelled;
            Ok(())
        },
    )
}
