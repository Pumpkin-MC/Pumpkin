use bytes::Bytes;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::java::client::dialog::{self as protocol, DialogAction, DialogLayout};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use tokio::sync::Mutex;
use wasmtime::component::Resource;

use crate::common::{from_wit_nbt_tree, to_wit_nbt_tree};
use crate::state::PluginHostState;
use crate::{
    events::{CleanupEvent, ToFromWasmEvent, consume_player},
    player::text_component_from_resource,
    pumpkin::plugin::{
        event::{
            DialogClearEvent as DialogClearEventData,
            DialogClickActionEvent as DialogClickActionEventData,
            DialogShowEvent as DialogShowEventData,
        },
        java_dialogs as wit,
        text::TextComponent as WitTextComponent,
    },
};
use pumpkin_core::plugin::api::events::dialog::{
    DialogClearEvent, DialogClickActionEvent, DialogShowEvent,
};

pub(crate) fn dialog_from_wit(
    state: &PluginHostState,
    dialog: &wit::Dialog,
) -> Result<protocol::Dialog, String> {
    let layout = match &dialog.layout {
        wit::DialogLayout::Notice(action) => DialogLayout::Notice {
            action: optional_button_from_wit(state, action.as_ref())?,
        },
        wit::DialogLayout::Confirmation(buttons) => DialogLayout::Confirmation {
            yes: button_from_wit(state, &buttons.yes)?,
            no: button_from_wit(state, &buttons.no)?,
        },
        wit::DialogLayout::MultiAction(layout) => {
            if layout.actions.is_empty() {
                return Err("a multi-action dialog needs at least one action".to_owned());
            }
            let actions = layout.actions.iter();
            DialogLayout::MultiAction {
                actions: actions
                    .map(|button| button_from_wit(state, button))
                    .collect::<Result<_, _>>()?,
                list: button_list_from_wit(state, &layout.list)?,
            }
        }
        wit::DialogLayout::DialogList(layout) => DialogLayout::DialogList {
            dialogs: layout.dialogs.clone(),
            list: button_list_from_wit(state, &layout.list)?,
        },
        wit::DialogLayout::ServerLinks(list) => DialogLayout::ServerLinks {
            list: button_list_from_wit(state, list)?,
        },
    };
    let body = dialog.body.iter().map(|body| match body {
        wit::DialogBody::PlainMessage(contents) => Ok(protocol::DialogBody::PlainMessage {
            contents: text_component_from_resource(state, contents),
        }),
        wit::DialogBody::Item(item) => {
            let item = state.get(item).map_err(|error| error.to_string())?;
            let item = item.try_lock().map_err(|error| error.to_string())?;
            Ok(protocol::DialogBody::Item { item: item.clone() })
        }
    });
    let inputs = dialog.inputs.iter().map(|input| protocol::DialogInput {
        key: input.key.clone(),
        label: text_component_from_resource(state, &input.label),
        control: control_from_wit(state, &input.control),
    });

    Ok(protocol::Dialog {
        layout,
        title: text_component_from_resource(state, &dialog.title),
        external_title: optional_text_from_wit(state, dialog.external_title.as_ref()),
        body: body.collect::<Result<_, String>>()?,
        inputs: inputs.collect(),
        after_action: match dialog.after_action {
            wit::AfterAction::Close => protocol::DialogAfterAction::Close,
            wit::AfterAction::None => protocol::DialogAfterAction::None,
            wit::AfterAction::WaitForResponse => protocol::DialogAfterAction::WaitForResponse,
        },
        can_close_with_escape: dialog.can_close_with_escape,
        pause: dialog.pause,
    })
}

fn optional_text_from_wit(
    state: &PluginHostState,
    text: Option<&Resource<WitTextComponent>>,
) -> Option<TextComponent> {
    text.map(|text| text_component_from_resource(state, text))
}

fn control_from_wit(
    state: &PluginHostState,
    control: &wit::DialogInputControl,
) -> protocol::DialogInputControl {
    use protocol::DialogInputControl;
    match control {
        wit::DialogInputControl::Bool(initial) => DialogInputControl::Boolean { initial: *initial },
        wit::DialogInputControl::Text(text) => DialogInputControl::Text {
            initial: text.initial.clone(),
            max_length: text.max_length,
        },
        wit::DialogInputControl::NumberRange(range) => DialogInputControl::NumberRange {
            start: range.start,
            end: range.end,
            initial: range.initial,
            step: range.step,
            label_format: range.label_format.clone(),
        },
        wit::DialogInputControl::SingleOption(input) => {
            let options = input.options.iter().map(|option| protocol::DialogOption {
                id: option.id.clone(),
                display: optional_text_from_wit(state, option.display.as_ref()),
            });
            DialogInputControl::SingleOption {
                options: options.collect(),
                initial: input.initial,
            }
        }
    }
}

fn button_list_from_wit(
    state: &PluginHostState,
    list: &wit::ButtonList,
) -> Result<protocol::DialogButtonList, String> {
    Ok(protocol::DialogButtonList {
        exit_action: optional_button_from_wit(state, list.exit_action.as_ref())?,
        columns: list.columns,
        button_width: list.button_width,
    })
}

fn optional_button_from_wit(
    state: &PluginHostState,
    button: Option<&wit::ActionButton>,
) -> Result<Option<protocol::ActionButton>, String> {
    button
        .map(|button| button_from_wit(state, button))
        .transpose()
}

fn button_from_wit(
    state: &PluginHostState,
    button: &wit::ActionButton,
) -> Result<protocol::ActionButton, String> {
    let action = button.action.as_ref().map(action_from_wit).transpose()?;
    Ok(protocol::ActionButton {
        label: text_component_from_resource(state, &button.label),
        tooltip: optional_text_from_wit(state, button.tooltip.as_ref()),
        width: button.width,
        action,
    })
}

fn action_from_wit(action: &wit::Action) -> Result<DialogAction, String> {
    Ok(match action {
        wit::Action::OpenUrl(url) => DialogAction::OpenUrl(url.clone()),
        wit::Action::RunCommand(command) => DialogAction::RunCommand(command.clone()),
        wit::Action::SuggestCommand(command) => DialogAction::SuggestCommand(command.clone()),
        wit::Action::CopyToClipboard(value) => DialogAction::CopyToClipboard(value.clone()),
        wit::Action::CustomClick(action) => DialogAction::Custom {
            id: action.id.clone(),
            payload: action.payload.as_ref().map(from_wit_nbt_tree).transpose()?,
        },
        wit::Action::RunCommandTemplate(template) => {
            DialogAction::RunCommandTemplate(template.clone())
        }
        wit::Action::CustomClickWithInputs(action) => DialogAction::CustomWithInputs {
            id: action.id.clone(),
            additions: match action.payload.as_ref().map(from_wit_nbt_tree).transpose()? {
                None => None,
                Some(NbtTag::Compound(additions)) => Some(additions),
                Some(_) => return Err(format!("the payload of {} is no compound", action.id)),
            },
        },
    })
}

pub(crate) fn dialog_to_wit(state: &mut PluginHostState, dialog: &protocol::Dialog) -> wit::Dialog {
    let layout = match &dialog.layout {
        DialogLayout::Notice { action } => {
            wit::DialogLayout::Notice(optional_button_to_wit(state, action.as_ref()))
        }
        DialogLayout::Confirmation { yes, no } => {
            wit::DialogLayout::Confirmation(wit::ConfirmationButtons {
                yes: button_to_wit(state, yes),
                no: button_to_wit(state, no),
            })
        }
        DialogLayout::MultiAction { actions, list } => {
            let actions = actions.iter();
            wit::DialogLayout::MultiAction(wit::MultiActionLayout {
                actions: actions.map(|button| button_to_wit(state, button)).collect(),
                list: button_list_to_wit(state, list),
            })
        }
        DialogLayout::DialogList { dialogs, list } => {
            wit::DialogLayout::DialogList(wit::DialogListLayout {
                dialogs: dialogs.clone(),
                list: button_list_to_wit(state, list),
            })
        }
        DialogLayout::ServerLinks { list } => {
            wit::DialogLayout::ServerLinks(button_list_to_wit(state, list))
        }
    };
    let body = dialog.body.iter();
    let body = body.map(|body| match body {
        protocol::DialogBody::PlainMessage { contents } => {
            wit::DialogBody::PlainMessage(text_to_wit(state, contents))
        }
        protocol::DialogBody::Item { item } => wit::DialogBody::Item(
            state
                .add(Arc::new(Mutex::new(item.clone())))
                .expect("failed to add item stack resource"),
        ),
    });
    let body = body.collect();
    let inputs = dialog.inputs.iter();
    let inputs = inputs.map(|input| wit::DialogInput {
        key: input.key.clone(),
        label: text_to_wit(state, &input.label),
        control: control_to_wit(state, &input.control),
    });

    wit::Dialog {
        layout,
        body,
        inputs: inputs.collect(),
        title: text_to_wit(state, &dialog.title),
        external_title: optional_text_to_wit(state, dialog.external_title.as_ref()),
        after_action: match dialog.after_action {
            protocol::DialogAfterAction::Close => wit::AfterAction::Close,
            protocol::DialogAfterAction::None => wit::AfterAction::None,
            protocol::DialogAfterAction::WaitForResponse => wit::AfterAction::WaitForResponse,
        },
        can_close_with_escape: dialog.can_close_with_escape,
        pause: dialog.pause,
    }
}

fn text_to_wit(state: &mut PluginHostState, text: &TextComponent) -> Resource<WitTextComponent> {
    state
        .add(text.clone())
        .expect("failed to add text component")
}

fn optional_text_to_wit(
    state: &mut PluginHostState,
    text: Option<&TextComponent>,
) -> Option<Resource<WitTextComponent>> {
    text.map(|text| text_to_wit(state, text))
}

fn control_to_wit(
    state: &mut PluginHostState,
    control: &protocol::DialogInputControl,
) -> wit::DialogInputControl {
    use protocol::DialogInputControl;
    match control {
        DialogInputControl::Boolean { initial } => wit::DialogInputControl::Bool(*initial),
        DialogInputControl::Text {
            initial,
            max_length,
        } => wit::DialogInputControl::Text(wit::DialogInputText {
            initial: initial.clone(),
            max_length: *max_length,
        }),
        DialogInputControl::NumberRange {
            start,
            end,
            initial,
            step,
            label_format,
        } => wit::DialogInputControl::NumberRange(wit::DialogInputNumberRange {
            start: *start,
            end: *end,
            initial: *initial,
            step: *step,
            label_format: label_format.clone(),
        }),
        DialogInputControl::SingleOption { options, initial } => {
            let options = options.iter().map(|option| wit::DialogOption {
                id: option.id.clone(),
                display: optional_text_to_wit(state, option.display.as_ref()),
            });
            wit::DialogInputControl::SingleOption(wit::DialogInputSingleOption {
                options: options.collect(),
                initial: *initial,
            })
        }
    }
}

fn button_list_to_wit(
    state: &mut PluginHostState,
    list: &protocol::DialogButtonList,
) -> wit::ButtonList {
    wit::ButtonList {
        exit_action: optional_button_to_wit(state, list.exit_action.as_ref()),
        columns: list.columns,
        button_width: list.button_width,
    }
}

fn optional_button_to_wit(
    state: &mut PluginHostState,
    button: Option<&protocol::ActionButton>,
) -> Option<wit::ActionButton> {
    button.map(|button| button_to_wit(state, button))
}

fn button_to_wit(
    state: &mut PluginHostState,
    button: &protocol::ActionButton,
) -> wit::ActionButton {
    wit::ActionButton {
        label: text_to_wit(state, &button.label),
        tooltip: optional_text_to_wit(state, button.tooltip.as_ref()),
        width: button.width,
        action: button.action.as_ref().map(action_to_wit),
    }
}

fn action_to_wit(action: &DialogAction) -> wit::Action {
    match action {
        DialogAction::OpenUrl(url) => wit::Action::OpenUrl(url.clone()),
        DialogAction::RunCommand(command) => wit::Action::RunCommand(command.clone()),
        DialogAction::SuggestCommand(command) => wit::Action::SuggestCommand(command.clone()),
        DialogAction::CopyToClipboard(value) => wit::Action::CopyToClipboard(value.clone()),
        DialogAction::Custom { id, payload } => wit::Action::CustomClick(wit::CustomClickAction {
            id: id.clone(),
            payload: payload.clone().map(to_wit_nbt_tree),
        }),
        DialogAction::RunCommandTemplate(template) => {
            wit::Action::RunCommandTemplate(template.clone())
        }
        DialogAction::CustomWithInputs { id, additions } => {
            wit::Action::CustomClickWithInputs(wit::CustomClickAction {
                id: id.clone(),
                payload: additions.clone().map(NbtTag::Compound).map(to_wit_nbt_tree),
            })
        }
    }
}

impl ToFromWasmEvent for DialogClickActionEvent {
    type Wit = DialogClickActionEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            player: state
                .add(self.player.clone())
                .expect("failed to add player resource"),
            id: self.id.clone(),
            payload: self.payload.as_ref().map(|p| p.to_vec()),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, state: &mut PluginHostState) -> Self {
        Self {
            player: consume_player(state, &data.player),
            id: data.id,
            payload: data.payload.map(Bytes::from),
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for DialogClearEvent {
    type Wit = DialogClearEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        Self::Wit {
            player: state
                .add(self.player.clone())
                .expect("failed to add player resource"),
            cancelled: self.cancelled,
        }
    }

    fn from_wasm_event(data: Self::Wit, state: &mut PluginHostState) -> Self {
        Self {
            player: consume_player(state, &data.player),
            cancelled: data.cancelled,
        }
    }
}

impl ToFromWasmEvent for DialogShowEvent {
    type Wit = DialogShowEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> Self::Wit {
        let dialog = dialog_to_wit(state, &self.dialog);
        Self::Wit {
            player: state
                .add(self.player.clone())
                .expect("failed to add player resource"),
            dialog,
            cancelled: self.cancelled,
        }
    }

    fn apply_wasm_event(&mut self, data: Self::Wit, state: &mut PluginHostState) {
        match dialog_from_wit(state, &data.dialog) {
            Ok(dialog) => self.dialog = dialog,
            Err(error) => tracing::warn!("A plugin returned an invalid dialog: {error}"),
        }
        data.cleanup_event(state);
        self.cancelled = data.cancelled;
    }
}
