use pumpkin_protocol::java::client::dialog::{
    ActionButton as ProtocolActionButton, Dialog as ProtocolDialog, DialogAction,
    DialogBody as ProtocolDialogBody, DialogInput as ProtocolDialogInput, DialogLink,
};
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::state::PluginHostState;
use crate::{
    events::CleanupEvent,
    pumpkin::plugin::{
        item_stack::ItemStack,
        java_dialogs::{
            Action, ActionButton, AfterAction, CustomClickAction, Dialog, DialogBody, DialogInput,
            DialogInputBool, DialogInputNumberRange, DialogInputSingleOption, DialogInputText,
            DialogType, Link, LinkLabel,
        },
        text::TextComponent,
    },
};
use wasmtime::component::Resource;

#[expect(
    clippy::needless_pass_by_value,
    reason = "The dialog owns nested handles that must not be reused after cleanup"
)]
pub(crate) fn take_dialog(
    state: &mut PluginHostState,
    dialog: Dialog,
) -> wasmtime::Result<ProtocolDialog> {
    let result = protocol_dialog_from_wasm(state, &dialog);
    dialog.cleanup_event(state);
    result
}

#[allow(clippy::too_many_lines)]
pub(crate) fn protocol_dialog_from_wasm(
    state: &PluginHostState,
    dialog: &Dialog,
) -> wasmtime::Result<ProtocolDialog> {
    let title = state.get(&dialog.title)?.clone();

    let body: Vec<_> = dialog
        .body
        .iter()
        .map(|b| {
            Ok(match b {
                DialogBody::PlainMessage(c) => ProtocolDialogBody::PlainMessage {
                    contents: state.get(c)?.clone(),
                },
                DialogBody::Item(item) => {
                    state.get(item)?;
                    ProtocolDialogBody::Item { item: 0 }
                }
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let inputs: Vec<_> = dialog
        .inputs
        .iter()
        .map(|i| {
            Ok(match i {
                DialogInput::Bool(b) => ProtocolDialogInput::Boolean {
                    label: state.get(&b.label)?.clone(),
                    default_value: b.default_value,
                },
                DialogInput::Text(t) => ProtocolDialogInput::Text {
                    label: state.get(&t.label)?.clone(),
                    placeholder: state.get(&t.placeholder)?.clone(),
                    default_value: t.default_value.clone(),
                },
                DialogInput::NumberRange(n) => ProtocolDialogInput::NumberRange {
                    label: state.get(&n.label)?.clone(),
                    min: n.min_value,
                    max: n.max_value,
                    initial: n.initial_value,
                    step: n.step,
                    label_format: n.label_format.clone(),
                },
                DialogInput::SingleOption(s) => ProtocolDialogInput::SingleOption {
                    label: state.get(&s.label)?.clone(),
                    options: s
                        .options
                        .iter()
                        .map(|o| state.get(o).cloned())
                        .collect::<wasmtime::Result<_>>()?,
                    initial_index: s.initial_index,
                },
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let buttons: Vec<_> = dialog
        .buttons
        .iter()
        .map(|b| {
            Ok(ProtocolActionButton {
                text: state.get(&b.text)?.clone(),
                tooltip: b
                    .tooltip
                    .as_ref()
                    .map(|t| state.get(t).cloned())
                    .transpose()?,
                width: b.width,
                action: match &b.action {
                    Action::OpenUrl(u) => DialogAction::OpenUrl { url: u.clone() },
                    Action::CustomClick(c) => DialogAction::Custom {
                        id: c.id.clone(),
                        payload: c.payload.clone(),
                    },
                },
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let links: Vec<_> = dialog
        .links
        .iter()
        .map(|l| {
            let label = match &l.label {
                LinkLabel::BuiltIn(t) => pumpkin_protocol::Label::BuiltIn((*t).into()),
                LinkLabel::Custom(c) => {
                    pumpkin_protocol::Label::TextComponent(Box::new(state.get(c)?.clone()))
                }
            };
            Ok(DialogLink {
                label,
                url: l.url.clone(),
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    Ok(ProtocolDialog {
        r#type: match dialog.type_ {
            DialogType::Notice => "minecraft:notice".to_string(),
            DialogType::Confirmation => "minecraft:confirmation".to_string(),
            DialogType::MultiAction => "minecraft:multi_action".to_string(),
            DialogType::DialogList => "minecraft:dialog_list".to_string(),
            DialogType::ServerLinks => "minecraft:server_links".to_string(),
        },
        title,
        body,
        inputs,
        buttons,
        links,
        exit_action: None,
        after_action: dialog.after_action.map(|a| match a {
            AfterAction::Peek => "peek".to_string(),
            AfterAction::Pop => "pop".to_string(),
        }),
        can_close_with_escape: dialog.can_close_with_escape,
        external_title: dialog
            .external_title
            .as_ref()
            .map(|t| state.get(t).cloned())
            .transpose()?,
    })
}

// Track only handles inserted by this conversion. No guest code runs while building a dialog.
#[derive(Default)]
struct Allocations {
    texts: Vec<Resource<TextComponent>>,
    items: Vec<Resource<ItemStack>>,
}

impl Allocations {
    fn text(
        &mut self,
        state: &mut PluginHostState,
        value: &pumpkin_util::text::TextComponent,
    ) -> wasmtime::Result<Resource<TextComponent>> {
        let handle = state.add::<TextComponent>(value.clone())?;
        self.texts.push(Resource::new_own(handle.rep()));
        Ok(handle)
    }
}

pub(super) fn protocol_dialog_to_wasm(
    state: &mut PluginHostState,
    dialog: &ProtocolDialog,
) -> wasmtime::Result<Dialog> {
    let mut handles = Allocations::default();
    let result = encode_dialog(state, dialog, &mut handles);
    if result.is_err() {
        handles.texts.cleanup_event(state);
        handles.items.cleanup_event(state);
    }
    result
}

#[allow(clippy::too_many_lines)]
fn encode_dialog(
    state: &mut PluginHostState,
    dialog: &ProtocolDialog,
    handles: &mut Allocations,
) -> wasmtime::Result<Dialog> {
    let title = handles.text(state, &dialog.title)?;

    let type_ = match dialog.r#type.as_str() {
        "minecraft:confirmation" => DialogType::Confirmation,
        "minecraft:multi_action" => DialogType::MultiAction,
        "minecraft:dialog_list" => DialogType::DialogList,
        "minecraft:server_links" => DialogType::ServerLinks,
        _ => DialogType::Notice,
    };

    let body = dialog
        .body
        .iter()
        .map(|b| {
            Ok(match b {
                ProtocolDialogBody::PlainMessage { contents } => {
                    let comp = handles.text(state, contents)?;
                    DialogBody::PlainMessage(comp)
                }
                ProtocolDialogBody::Item { item: _ } => {
                    let item_res = state.add::<ItemStack>(Arc::new(Mutex::new(
                        pumpkin_data::item_stack::ItemStack::new(0, &pumpkin_data::item::Item::AIR),
                    )))?;
                    handles.items.push(Resource::new_own(item_res.rep()));
                    DialogBody::Item(item_res)
                }
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let inputs = dialog
        .inputs
        .iter()
        .map(|i| {
            Ok(match i {
                ProtocolDialogInput::Boolean {
                    label,
                    default_value,
                } => {
                    let lbl = handles.text(state, label)?;
                    DialogInput::Bool(DialogInputBool {
                        label: lbl,
                        default_value: *default_value,
                    })
                }
                ProtocolDialogInput::Text {
                    label,
                    placeholder,
                    default_value,
                } => {
                    let lbl = handles.text(state, label)?;
                    let ph = handles.text(state, placeholder)?;
                    DialogInput::Text(DialogInputText {
                        label: lbl,
                        placeholder: ph,
                        default_value: default_value.clone(),
                    })
                }
                ProtocolDialogInput::NumberRange {
                    label,
                    min,
                    max,
                    initial,
                    step,
                    label_format,
                } => {
                    let lbl = handles.text(state, label)?;
                    DialogInput::NumberRange(DialogInputNumberRange {
                        label: lbl,
                        min_value: *min,
                        max_value: *max,
                        initial_value: *initial,
                        step: *step,
                        label_format: label_format.clone(),
                    })
                }
                ProtocolDialogInput::SingleOption {
                    label,
                    options,
                    initial_index,
                } => {
                    let lbl = handles.text(state, label)?;
                    let opts = options
                        .iter()
                        .map(|o| handles.text(state, o))
                        .collect::<wasmtime::Result<_>>()?;
                    DialogInput::SingleOption(DialogInputSingleOption {
                        label: lbl,
                        options: opts,
                        initial_index: *initial_index,
                    })
                }
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let buttons = dialog
        .buttons
        .iter()
        .map(|b| {
            let text = handles.text(state, &b.text)?;
            let tooltip = b
                .tooltip
                .as_ref()
                .map(|t| handles.text(state, t))
                .transpose()?;
            let action = match &b.action {
                DialogAction::OpenUrl { url } => Action::OpenUrl(url.clone()),
                DialogAction::Custom { id, payload } => Action::CustomClick(CustomClickAction {
                    id: id.clone(),
                    payload: payload.clone(),
                }),
            };
            Ok(ActionButton {
                text,
                tooltip,
                width: b.width,
                action,
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let links = dialog
        .links
        .iter()
        .map(|l| {
            let label = match &l.label {
                pumpkin_protocol::Label::BuiltIn(t) => LinkLabel::BuiltIn((*t).into()),
                pumpkin_protocol::Label::TextComponent(c) => {
                    let comp = handles.text(state, c)?;
                    LinkLabel::Custom(comp)
                }
            };
            Ok(Link {
                label,
                url: l.url.clone(),
            })
        })
        .collect::<wasmtime::Result<_>>()?;

    let external_title = dialog
        .external_title
        .as_ref()
        .map(|t| handles.text(state, t))
        .transpose()?;

    Ok(Dialog {
        title,
        type_,
        body,
        inputs,
        buttons,
        links,
        after_action: dialog.after_action.as_deref().map(|a| match a {
            "peek" => AfterAction::Peek,
            _ => AfterAction::Pop,
        }),
        can_close_with_escape: dialog.can_close_with_escape,
        external_title,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::text::TextComponent;

    #[test]
    fn nested_failure_releases_text_and_item_handles() -> wasmtime::Result<()> {
        let mut state = PluginHostState::new();
        let dialog = ProtocolDialog {
            r#type: "minecraft:notice".into(),
            title: TextComponent::text("notice"),
            body: vec![ProtocolDialogBody::Item { item: 0 }],
            inputs: vec![],
            buttons: vec![],
            links: vec![],
            exit_action: None,
            after_action: None,
            can_close_with_escape: true,
            external_title: Some(TextComponent::text("external")),
        };
        state.resource_table.set_max_capacity(2);
        assert!(protocol_dialog_to_wasm(&mut state, &dialog).is_err());
        assert!(state.resource_table.is_empty());

        state.resource_table.set_max_capacity(3);
        let returned = protocol_dialog_to_wasm(&mut state, &dialog)?;
        returned.title.cleanup_event(&mut state);
        assert!(take_dialog(&mut state, returned).is_err());
        assert!(state.resource_table.is_empty());
        Ok(())
    }
}
