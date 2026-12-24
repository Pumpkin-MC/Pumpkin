use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::ser::NetworkWriteExt;

pub struct DialogNBT<'a>(pub DialogNBTSource<'a>);

impl<'a> DialogNBT<'a> {
    #[must_use]
    pub const fn from_dialog(dialog: &'a Dialog) -> Self {
        Self(DialogNBTSource::Struct(dialog))
    }

    #[must_use]
    pub const fn from_nbt(compound: &'a NbtCompound) -> Self {
        Self(DialogNBTSource::Nbt(compound))
    }

    pub fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        let nbt = match &self.0 {
            DialogNBTSource::Struct(dialog) => dialog.to_nbt(*version),
            DialogNBTSource::Nbt(nbt) => (*nbt).clone(),
        };
        write.write_nbt_with_version(Some(&NbtTag::Compound(nbt)), version)
    }
}

pub enum DialogNBTSource<'a> {
    Struct(&'a Dialog),
    Nbt(&'a NbtCompound),
}

/// Vanilla `Dialog` with its `CommonDialogData`.
#[derive(Clone)]
pub struct Dialog {
    pub layout: DialogLayout,
    pub title: TextComponent,
    pub external_title: Option<TextComponent>,
    pub body: Vec<DialogBody>,
    pub inputs: Vec<DialogInput>,
    pub after_action: DialogAfterAction,
    pub can_close_with_escape: bool,
    pub pause: bool,
}

#[derive(Clone, Debug)]
pub enum DialogLayout {
    /// The client shows its own OK button without an action.
    Notice {
        action: Option<ActionButton>,
    },
    Confirmation {
        yes: ActionButton,
        no: ActionButton,
    },
    MultiAction {
        actions: Vec<ActionButton>,
        list: DialogButtonList,
    },
    /// Buttons that open the registered dialogs with these ids.
    DialogList {
        dialogs: Vec<String>,
        list: DialogButtonList,
    },
    /// The links of the server links packet.
    ServerLinks {
        list: DialogButtonList,
    },
}

#[derive(Clone, Debug, Default)]
pub struct DialogButtonList {
    pub exit_action: Option<ActionButton>,
    pub columns: Option<u32>,
    /// `MultiAction` ignores it, its buttons have their own.
    pub button_width: Option<u32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DialogAfterAction {
    #[default]
    Close,
    None,
    WaitForResponse,
}

#[derive(Clone)]
pub enum DialogBody {
    PlainMessage { contents: TextComponent },
    Item { item: ItemStack },
}

#[derive(Clone, Debug)]
pub struct DialogInput {
    /// The name of the value in the actions that contain the inputs.
    pub key: String,
    pub label: TextComponent,
    pub control: DialogInputControl,
}

#[derive(Clone, Debug)]
pub enum DialogInputControl {
    Boolean {
        initial: bool,
    },
    Text {
        initial: String,
        max_length: Option<u32>,
    },
    NumberRange {
        start: f32,
        end: f32,
        initial: Option<f32>,
        step: Option<f32>,
        label_format: Option<String>,
    },
    SingleOption {
        options: Vec<DialogOption>,
        initial: Option<u32>,
    },
}

#[derive(Clone, Debug)]
pub struct DialogOption {
    /// The value that is sent.
    pub id: String,
    pub display: Option<TextComponent>,
}

#[derive(Clone, Debug)]
pub struct ActionButton {
    pub label: TextComponent,
    pub tooltip: Option<TextComponent>,
    pub width: Option<u32>,
    pub action: Option<DialogAction>,
}

#[derive(Clone, Debug)]
pub enum DialogAction {
    OpenUrl(String),
    RunCommand(String),
    SuggestCommand(String),
    CopyToClipboard(String),
    Custom {
        id: String,
        payload: Option<NbtTag>,
    },
    /// Runs a command in which `$(key)` is replaced by the inputs.
    RunCommandTemplate(String),
    /// Like `Custom`, and the payload also contains the inputs.
    CustomWithInputs {
        id: String,
        additions: Option<NbtCompound>,
    },
}

/// Collects the fields of a compound, and leaves out those that have the default of vanilla.
struct Fields {
    nbt: NbtCompound,
    version: JavaMinecraftVersion,
}

impl Fields {
    fn new(version: JavaMinecraftVersion) -> Self {
        Self {
            nbt: NbtCompound::new(),
            version,
        }
    }

    fn typed(version: JavaMinecraftVersion, name: &str) -> Self {
        let mut fields = Self::new(version);
        fields.string("type", format!("minecraft:{name}"));
        fields
    }

    fn string(&mut self, name: &str, value: impl Into<String>) {
        self.nbt.put_string(name, value.into());
    }

    fn text(&mut self, name: &str, value: &TextComponent) {
        let value = value.to_nbt_tag_for_version(&self.version);
        self.nbt.put(name, value);
    }

    fn optional_text(&mut self, name: &str, value: Option<&TextComponent>) {
        if let Some(value) = value {
            self.text(name, value);
        }
    }

    fn optional_int(&mut self, name: &str, value: Option<u32>) {
        if let Some(value) = value {
            self.nbt.put_int(name, value.min(i32::MAX as u32) as i32);
        }
    }

    fn optional_button(&mut self, name: &str, value: Option<&ActionButton>) {
        if let Some(value) = value {
            self.nbt.put_compound(name, value.to_nbt(self.version));
        }
    }

    fn list<T>(
        &mut self,
        name: &str,
        values: &[T],
        to_nbt: impl Fn(&T, JavaMinecraftVersion) -> NbtCompound,
    ) {
        let values = values.iter();
        let values = values.map(|value| NbtTag::Compound(to_nbt(value, self.version)));
        self.nbt.put_list(name, values.collect());
    }
}

impl Dialog {
    #[must_use]
    pub fn to_nbt(&self, version: JavaMinecraftVersion) -> NbtCompound {
        let mut fields = self.layout.fields(version);
        fields.text("title", &self.title);
        fields.optional_text("external_title", self.external_title.as_ref());
        fields.list("body", &self.body, DialogBody::to_nbt);
        fields.list("inputs", &self.inputs, DialogInput::to_nbt);
        let after_action = match self.after_action {
            DialogAfterAction::Close => "close",
            DialogAfterAction::None => "none",
            DialogAfterAction::WaitForResponse => "wait_for_response",
        };
        fields.string("after_action", after_action);
        fields
            .nbt
            .put_bool("can_close_with_escape", self.can_close_with_escape);
        fields.nbt.put_bool("pause", self.pause);
        fields.nbt
    }
}

impl DialogLayout {
    fn fields(&self, version: JavaMinecraftVersion) -> Fields {
        let (mut fields, list) = match self {
            Self::Notice { action } => {
                let mut fields = Fields::typed(version, "notice");
                fields.optional_button("action", action.as_ref());
                return fields;
            }
            Self::Confirmation { yes, no } => {
                let mut fields = Fields::typed(version, "confirmation");
                fields.optional_button("yes", Some(yes));
                fields.optional_button("no", Some(no));
                return fields;
            }
            Self::MultiAction { actions, list } => {
                let mut fields = Fields::typed(version, "multi_action");
                fields.list("actions", actions, ActionButton::to_nbt);
                (fields, list)
            }
            Self::DialogList { dialogs, list } => {
                let mut fields = Fields::typed(version, "dialog_list");
                let dialogs = dialogs.iter();
                let dialogs = dialogs.map(|id| NbtTag::String(id.as_str().into()));
                fields.nbt.put_list("dialogs", dialogs.collect());
                (fields, list)
            }
            Self::ServerLinks { list } => (Fields::typed(version, "server_links"), list),
        };
        fields.optional_button("exit_action", list.exit_action.as_ref());
        fields.optional_int("columns", list.columns);
        fields.optional_int("button_width", list.button_width);
        fields
    }
}

impl DialogBody {
    fn to_nbt(&self, version: JavaMinecraftVersion) -> NbtCompound {
        match self {
            Self::PlainMessage { contents } => {
                let mut fields = Fields::typed(version, "plain_message");
                fields.text("contents", contents);
                fields.nbt
            }
            Self::Item { item } => {
                let mut fields = Fields::typed(version, "item");
                fields.nbt.put("item", item.write_item_stack_template());
                fields.nbt
            }
        }
    }
}

impl DialogInput {
    fn to_nbt(&self, version: JavaMinecraftVersion) -> NbtCompound {
        let mut fields = match &self.control {
            DialogInputControl::Boolean { initial } => {
                let mut fields = Fields::typed(version, "boolean");
                fields.nbt.put_bool("initial", *initial);
                fields
            }
            DialogInputControl::Text {
                initial,
                max_length,
            } => {
                let mut fields = Fields::typed(version, "text");
                fields.string("initial", initial);
                fields.optional_int("max_length", *max_length);
                fields
            }
            DialogInputControl::NumberRange {
                start,
                end,
                initial,
                step,
                label_format,
            } => {
                let mut fields = Fields::typed(version, "number_range");
                fields.nbt.put_float("start", *start);
                fields.nbt.put_float("end", *end);
                if let Some(initial) = initial {
                    fields.nbt.put_float("initial", *initial);
                }
                if let Some(step) = step {
                    fields.nbt.put_float("step", *step);
                }
                if let Some(label_format) = label_format {
                    fields.string("label_format", label_format);
                }
                fields
            }
            DialogInputControl::SingleOption { options, initial } => {
                let mut fields = Fields::typed(version, "single_option");
                let options = (0..).zip(options).map(|(index, option)| {
                    let mut entry = Fields::new(version);
                    entry.string("id", &option.id);
                    entry.optional_text("display", option.display.as_ref());
                    entry.nbt.put_bool("initial", *initial == Some(index));
                    NbtTag::Compound(entry.nbt)
                });
                fields.nbt.put_list("options", options.collect());
                fields
            }
        };
        fields.string("key", &self.key);
        fields.text("label", &self.label);
        fields.nbt
    }
}

impl ActionButton {
    fn to_nbt(&self, version: JavaMinecraftVersion) -> NbtCompound {
        let mut fields = Fields::new(version);
        fields.text("label", &self.label);
        fields.optional_text("tooltip", self.tooltip.as_ref());
        fields.optional_int("width", self.width);
        if let Some(action) = &self.action {
            fields.nbt.put_compound("action", action.to_nbt(version));
        }
        fields.nbt
    }
}

impl DialogAction {
    fn to_nbt(&self, version: JavaMinecraftVersion) -> NbtCompound {
        let (name, field, value) = match self {
            Self::OpenUrl(url) => ("open_url", "url", url),
            Self::RunCommand(command) => ("run_command", "command", command),
            Self::SuggestCommand(command) => ("suggest_command", "command", command),
            Self::CopyToClipboard(value) => ("copy_to_clipboard", "value", value),
            Self::Custom { id, .. } => ("custom", "id", id),
            Self::RunCommandTemplate(template) => ("dynamic/run_command", "template", template),
            Self::CustomWithInputs { id, .. } => ("dynamic/custom", "id", id),
        };
        let mut fields = Fields::typed(version, name);
        fields.string(field, value);
        match self {
            Self::Custom {
                payload: Some(payload),
                ..
            } => fields.nbt.put("payload", payload.clone()),
            Self::CustomWithInputs {
                additions: Some(additions),
                ..
            } => fields.nbt.put_compound("additions", additions.clone()),
            _ => {}
        }
        fields.nbt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmation_matches_the_vanilla_codec() {
        let button = |label: &str, action| ActionButton {
            label: TextComponent::text(label.to_owned()),
            tooltip: None,
            width: Some(80),
            action,
        };
        let dialog = Dialog {
            layout: DialogLayout::Confirmation {
                yes: button(
                    "Yes",
                    Some(DialogAction::CustomWithInputs {
                        id: "demo:save".into(),
                        additions: None,
                    }),
                ),
                no: button("No", None),
            },
            title: TextComponent::text("Title"),
            external_title: None,
            body: vec![DialogBody::Item {
                item: ItemStack::new(2, &pumpkin_data::item::Item::STONE),
            }],
            inputs: vec![DialogInput {
                key: "size".into(),
                label: TextComponent::text("Size"),
                control: DialogInputControl::SingleOption {
                    options: ["s", "l"]
                        .map(|id| DialogOption {
                            id: id.into(),
                            display: None,
                        })
                        .into(),
                    initial: Some(1),
                },
            }],
            after_action: DialogAfterAction::WaitForResponse,
            can_close_with_escape: true,
            pause: true,
        };
        let nbt = dialog.to_nbt(JavaMinecraftVersion::V_26_4);
        let json = pumpkin_util::text::nbt_tag_to_json(&NbtTag::Compound(nbt));
        assert_eq!(
            json,
            serde_json::json!({
                "type": "minecraft:confirmation",
                "yes": {
                    "label": "Yes",
                    "width": 80,
                    "action": { "type": "minecraft:dynamic/custom", "id": "demo:save" },
                },
                "no": { "label": "No", "width": 80 },
                "title": "Title",
                "body": [{
                    "type": "minecraft:item",
                    "item": { "id": "minecraft:stone", "count": 2 },
                }],
                "inputs": [{
                    "type": "minecraft:single_option",
                    "key": "size",
                    "label": "Size",
                    "options": [{ "id": "s", "initial": 0 }, { "id": "l", "initial": 1 }],
                }],
                "after_action": "wait_for_response",
                "can_close_with_escape": 1,
                "pause": 1,
            })
        );
    }
}
