use crate::state::PluginHostState;
use crate::{
    events::{CleanupEvent, ToFromWasmEvent, to_wasm_block_position},
    pumpkin::plugin::event::{
        RaidFinishEvent as RaidFinishEventData, RaidSpawnWaveEvent as RaidSpawnWaveEventData,
        RaidStopEvent as RaidStopEventData, RaidTriggerEvent as RaidTriggerEventData,
    },
};
use pumpkin_core::plugin::raid::{
    raid_finish::RaidFinishEvent, raid_spawn_wave::RaidSpawnWaveEvent, raid_stop::RaidStopEvent,
    raid_trigger::RaidTriggerEvent,
};

impl ToFromWasmEvent for RaidFinishEvent {
    type Wit = RaidFinishEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            victory: self.victory,
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }
}

impl ToFromWasmEvent for RaidSpawnWaveEvent {
    type Wit = RaidSpawnWaveEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            wave: self.wave,
            pos: to_wasm_block_position(self.pos),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }
}

impl ToFromWasmEvent for RaidStopEvent {
    type Wit = RaidStopEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            reason: self.reason.clone(),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
        self.reason = data.reason;
    }
}

impl ToFromWasmEvent for RaidTriggerEvent {
    type Wit = RaidTriggerEventData;

    fn to_wasm_event(&self, _state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            pos: to_wasm_block_position(self.pos),
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }
}
