use crate::pumpkin::plugin::{
    entity::Entity,
    java_dialogs::{Dialog, DialogBody, DialogInput, LinkLabel},
};
use crate::state::{FromResource, PluginHostState};
use wasmtime::component::Resource;

pub fn cleanup_entity(state: &mut PluginHostState, entity: &Resource<Entity>) {
    state.discard_to_be_removed(entity);
}

pub trait CleanupEvent {
    fn cleanup_event(&self, state: &mut PluginHostState);
}

impl<T: FromResource> CleanupEvent for Resource<T> {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        // A stale index may have been reused for a different resource type.
        if self.owned() && state.get_unchecked(self).is_ok() {
            state.discard_to_be_removed(self);
        }
    }
}

impl<T: CleanupEvent> CleanupEvent for Option<T> {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        if let Some(value) = self {
            value.cleanup_event(state);
        }
    }
}

impl<T: CleanupEvent> CleanupEvent for Vec<T> {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        for value in self {
            value.cleanup_event(state);
        }
    }
}

impl CleanupEvent for Dialog {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        self.title.cleanup_event(state);
        for body in &self.body {
            match body {
                DialogBody::PlainMessage(text) => text.cleanup_event(state),
                DialogBody::Item(item) => item.cleanup_event(state),
            }
        }
        for input in &self.inputs {
            match input {
                DialogInput::Bool(b) => b.label.cleanup_event(state),
                DialogInput::Text(t) => {
                    t.label.cleanup_event(state);
                    t.placeholder.cleanup_event(state);
                }
                DialogInput::NumberRange(n) => n.label.cleanup_event(state),
                DialogInput::SingleOption(s) => {
                    s.label.cleanup_event(state);
                    s.options.cleanup_event(state);
                }
            }
        }
        for button in &self.buttons {
            button.text.cleanup_event(state);
            button.tooltip.cleanup_event(state);
        }
        for link in &self.links {
            if let LinkLabel::Custom(c) = &link.label {
                c.cleanup_event(state);
            }
        }
        self.external_title.cleanup_event(state);
    }
}

#[cfg(test)]
mod tests {
    use super::PluginHostState;
    use crate::events::{ToFromWasmEvent, WasmEvent, set_event_inner};
    use pumpkin_core::plugin::api::events::entity::piglin_barter::PiglinBarterEvent;
    use pumpkin_data::item_stack::ItemStack;

    #[test]
    fn failed_list_allocation_releases_the_partial_list_and_prior_fields() {
        let mut state = PluginHostState::new();
        state.resource_table.set_max_capacity(2);
        let event = PiglinBarterEvent::new(
            1,
            ItemStack::EMPTY.clone(),
            vec![ItemStack::EMPTY.clone(); 2],
        );
        assert!(event.to_wasm_event(&mut state).is_err());
        assert!(state.resource_table.is_empty());
    }

    #[test]
    fn cancel_only_writeback_releases_scalar_and_list_handles() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let mut event = PiglinBarterEvent::new(
            1,
            ItemStack::EMPTY.clone(),
            vec![ItemStack::EMPTY.clone(); 2],
        );
        let mut data = event.to_wasm_event(&mut state)?;
        assert_eq!(state.resource_table.len(), 3);
        data.cancelled = true;
        data.entity_id = 42;
        event.apply_wasm_event(data, &mut state)?;
        assert!(event.cancelled);
        assert_eq!(event.entity_id, 1);
        assert!(state.resource_table.is_empty());
        Ok(())
    }

    #[test]
    fn rejected_write_to_empty_event_releases_incoming_handles() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let slot = state.add::<WasmEvent>(None)?;
        let event = PiglinBarterEvent::new(1, ItemStack::EMPTY.clone(), Vec::new());
        let data = event.to_wasm_event(&mut state)?;
        assert!(
            set_event_inner(&mut state, &slot, data, PiglinBarterEvent::apply_wasm_event).is_err()
        );
        state.drop(slot)?;
        assert!(state.resource_table.is_empty());
        Ok(())
    }
}
