use pumpkin_nbt::{
    Nbt,
    compound::NbtCompound,
    deserializer::{NbtReadHelperJava, NbtStreamReader},
    tag::NbtTag,
};
use pumpkin_util::text::TextComponent;

use crate::ser::NetworkWriteExt;
use pumpkin_util::version::JavaMinecraftVersion;

pub struct DialogNBT<'a>(pub DialogNBTSource<'a>);

impl<'a> DialogNBT<'a> {
    #[must_use]
    pub const fn from_dialog(dialog: &'a Dialog) -> Self {
        Self(DialogNBTSource::Struct(dialog))
    }

    #[must_use]
    pub const fn from_nbt(compound: &'a pumpkin_nbt::compound::NbtCompound) -> Self {
        Self(DialogNBTSource::Nbt(compound))
    }

    pub fn write_packet_data(
        &self,
        mut write: impl std::io::Write,
        version: &JavaMinecraftVersion,
    ) -> Result<(), crate::ser::WritingError> {
        match &self.0 {
            DialogNBTSource::Struct(dialog) => {
                let tag = NbtTag::Compound(dialog.to_nbt(version));
                write.write_nbt_with_version(Some(&tag), version)?;
                Ok(())
            }
            DialogNBTSource::Nbt(nbt) => {
                let tag = pumpkin_nbt::tag::NbtTag::Compound((*nbt).clone());
                write.write_nbt_with_version(Some(&tag), version)?;
                Ok(())
            }
        }
    }
}

pub enum DialogNBTSource<'a> {
    Struct(&'a Dialog),
    Nbt(&'a pumpkin_nbt::compound::NbtCompound),
}

#[derive(Clone, Debug)]
pub struct Dialog {
    pub r#type: String,
    pub title: TextComponent,
    pub body: Vec<DialogBody>,
    pub inputs: Vec<DialogInput>,
    pub buttons: Vec<ActionButton>,
    pub links: Vec<DialogLink>,
    pub exit_action: Option<DialogAction>,
    pub after_action: Option<String>,
    pub can_close_with_escape: bool,
    pub external_title: Option<TextComponent>,
}

#[derive(Clone, Debug)]
pub enum DialogBody {
    PlainMessage { contents: TextComponent },
    Item { item: i32 }, // TODO: ItemStack serialization to NBT
}

#[derive(Clone, Debug)]
pub enum DialogInput {
    Boolean {
        label: TextComponent,
        default_value: bool,
    },
    Text {
        label: TextComponent,
        placeholder: TextComponent,
        default_value: String,
    },
    NumberRange {
        label: TextComponent,
        min: f32,
        max: f32,
        initial: f32,
        step: f32,
        label_format: Option<String>,
    },
    SingleOption {
        label: TextComponent,
        options: Vec<TextComponent>,
        initial_index: u32,
    },
}

#[derive(Clone, Debug)]
pub struct ActionButton {
    pub text: TextComponent,
    pub tooltip: Option<TextComponent>,
    pub width: Option<u32>,
    pub action: DialogAction,
}

#[derive(Clone, Debug)]
pub enum DialogAction {
    OpenUrl {
        url: String,
    },
    Custom {
        id: String,
        payload: Option<Vec<u8>>,
    },
}

#[derive(Clone, Debug)]
pub struct DialogLink {
    pub label: crate::Label,
    pub url: String,
}

/// Reads an NBT tag from raw bytes (the wire format used for dialog payloads).
/// The vanilla `payload` field is an arbitrary `BinaryTagHolder`, so any root
/// tag type is accepted, not only compounds. Named NBT documents are supported
/// as a fallback. Returns `None` for empty/invalid input or trailing bytes.
fn parse_nbt(bytes: &[u8]) -> Option<NbtTag> {
    if bytes.is_empty() {
        return None;
    }
    let (unnamed, consumed) = {
        let mut cursor = std::io::Cursor::new(bytes);
        let mut reader = NbtReadHelperJava::new(NbtStreamReader(&mut cursor));
        let parsed = NbtTag::deserialize(&mut reader).ok();
        drop(reader);
        (parsed, cursor.position() as usize)
    };
    if let Some(tag) = unnamed.filter(|_| consumed == bytes.len()) {
        return Some(tag);
    }
    let mut cursor = std::io::Cursor::new(bytes);
    let mut reader = NbtReadHelperJava::new(NbtStreamReader(&mut cursor));
    let named = Nbt::read(&mut reader).ok();
    drop(reader);
    named
        .filter(|_| cursor.position() as usize == bytes.len())
        .map(|nbt| NbtTag::Compound(nbt.root_tag))
}

/// Normalizes `after_action` to the vanilla values. The plugin API uses
/// `peek`/`pop`; vanilla expects `none`/`close`/`wait_for_response`.
fn normalize_after_action(value: &str) -> &str {
    match value {
        "peek" => "none",
        "pop" => "close",
        other => other,
    }
}

fn text_tag(text: &TextComponent, version: &JavaMinecraftVersion) -> NbtTag {
    text.to_nbt_tag_for_version(version)
}

fn action_to_nbt(action: &DialogAction) -> NbtTag {
    let mut compound = NbtCompound::new();
    match action {
        DialogAction::OpenUrl { url } => {
            compound.put_string("type", "minecraft:open_url".to_string());
            compound.put_string("url", url.clone());
        }
        DialogAction::Custom { id, payload } => {
            compound.put_string("type", "minecraft:custom".to_string());
            compound.put_string("id", id.clone());
            // Static custom actions carry an arbitrary NBT tag in `payload`;
            // `additions` only exists for `dynamic/custom`.
            if let Some(payload) = payload
                && let Some(tag) = parse_nbt(payload)
            {
                compound.put("payload", tag);
            }
        }
    }
    NbtTag::Compound(compound)
}

fn button_to_nbt(button: &ActionButton, version: &JavaMinecraftVersion) -> NbtTag {
    let mut compound = NbtCompound::new();
    compound.put("label", text_tag(&button.text, version));
    if let Some(tooltip) = &button.tooltip {
        compound.put("tooltip", text_tag(tooltip, version));
    }
    if let Some(width) = button.width {
        compound.put_int("width", i32::try_from(width.clamp(1, 1024)).unwrap_or(1024));
    }
    compound.put("action", action_to_nbt(&button.action));
    NbtTag::Compound(compound)
}

/// Vanilla expects `exit_action` to be a full button (label required), not a
/// bare action.
fn exit_action_to_nbt(action: &DialogAction, version: &JavaMinecraftVersion) -> NbtTag {
    let mut compound = NbtCompound::new();
    compound.put(
        "label",
        text_tag(&TextComponent::text("Close".to_string()), version),
    );
    compound.put("action", action_to_nbt(action));
    NbtTag::Compound(compound)
}

fn default_button(label: &str, id: &str) -> ActionButton {
    ActionButton {
        text: TextComponent::text(label.to_owned()),
        tooltip: None,
        width: None,
        action: DialogAction::Custom {
            id: id.to_string(),
            payload: None,
        },
    }
}

fn slug(text: &TextComponent) -> String {
    let plain = text.clone().get_text().to_lowercase();
    let mut out = String::new();
    for ch in plain.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    out
}

fn input_to_nbt(input: &DialogInput, key: &str, version: &JavaMinecraftVersion) -> NbtTag {
    let mut compound = NbtCompound::new();
    compound.put_string("key", key.to_string());
    match input {
        DialogInput::Boolean {
            label,
            default_value,
        } => {
            compound.put_string("type", "minecraft:boolean".to_string());
            compound.put("label", text_tag(label, version));
            compound.put_bool("initial", *default_value);
            compound.put_string("on_true", "true".to_string());
            compound.put_string("on_false", "false".to_string());
        }
        DialogInput::Text {
            label,
            default_value,
            ..
        } => {
            compound.put_string("type", "minecraft:text".to_string());
            compound.put("label", text_tag(label, version));
            compound.put_string("initial", default_value.clone());
            // Vanilla requires a positive maximum length; 32 is the default.
            compound.put_int("max_length", 32);
        }
        DialogInput::NumberRange {
            label,
            min,
            max,
            initial,
            step,
            label_format,
        } => {
            compound.put_string("type", "minecraft:number_range".to_string());
            compound.put("label", text_tag(label, version));
            compound.put_float("start", *min);
            compound.put_float("end", *max);
            compound.put_float("initial", *initial);
            compound.put_float("step", *step);
            if let Some(format) = label_format {
                compound.put_string("label_format", format.clone());
            }
        }
        DialogInput::SingleOption {
            label,
            options,
            initial_index,
        } => {
            compound.put_string("type", "minecraft:single_option".to_string());
            compound.put("label", text_tag(label, version));
            let selected = usize::try_from(*initial_index).unwrap_or(0);
            let selected = if selected < options.len() {
                selected
            } else {
                0
            };
            let mut used: Vec<String> = Vec::new();
            let options: Vec<NbtTag> = options
                .iter()
                .enumerate()
                .map(|(index, option)| {
                    let base = {
                        let slug = slug(option);
                        if slug.is_empty() {
                            format!("option_{index}")
                        } else {
                            slug
                        }
                    };
                    let mut option_id = base.clone();
                    let mut suffix = 2;
                    while used.contains(&option_id) {
                        option_id = format!("{base}_{suffix}");
                        suffix += 1;
                    }
                    used.push(option_id.clone());
                    let mut entry = NbtCompound::new();
                    entry.put_string("id", option_id);
                    entry.put("display", text_tag(option, version));
                    entry.put_bool("initial", index == selected);
                    NbtTag::Compound(entry)
                })
                .collect();
            compound.put_list("options", options);
        }
    }
    NbtTag::Compound(compound)
}

impl Dialog {
    /// Serializes this dialog to the NBT form expected by the client
    /// (`minecraft:show_dialog` packet).
    ///
    /// Inputs get stable, derived `key`s (`input_0`, `input_1`, ...) because the
    /// plugin API does not expose input keys yet.
    #[must_use]
    #[allow(clippy::too_many_lines)]
    pub fn to_nbt(&self, version: &JavaMinecraftVersion) -> NbtCompound {
        let mut root = NbtCompound::new();
        root.put_string("type", self.r#type.clone());
        root.put("title", text_tag(&self.title, version));
        if let Some(external_title) = &self.external_title {
            root.put("external_title", text_tag(external_title, version));
        }
        root.put_bool("can_close_with_escape", self.can_close_with_escape);
        if let Some(after_action) = &self.after_action {
            let after_action = normalize_after_action(after_action);
            root.put_string("after_action", after_action.to_string());
            // Vanilla only accepts `none` when the dialog does not pause.
            if after_action == "none" {
                root.put_bool("pause", false);
            }
        }

        let body: Vec<NbtTag> = self
            .body
            .iter()
            .filter_map(|body| match body {
                DialogBody::PlainMessage { contents } => {
                    let mut compound = NbtCompound::new();
                    compound.put_string("type", "minecraft:plain_message".to_string());
                    compound.put("contents", text_tag(contents, version));
                    Some(NbtTag::Compound(compound))
                }
                // TODO: ItemStack NBT is not modeled yet, skip rather than send
                // invalid data.
                DialogBody::Item { .. } => None,
            })
            .collect();
        if !body.is_empty() {
            root.put_list("body", body);
        }

        if !self.inputs.is_empty() {
            let mut used: Vec<String> = Vec::new();
            let inputs: Vec<NbtTag> = self
                .inputs
                .iter()
                .enumerate()
                .map(|(index, input)| {
                    let label = match input {
                        DialogInput::Boolean { label, .. }
                        | DialogInput::Text { label, .. }
                        | DialogInput::NumberRange { label, .. }
                        | DialogInput::SingleOption { label, .. } => label,
                    };
                    let base = {
                        let slug = slug(label);
                        if slug.is_empty() {
                            format!("input_{index}")
                        } else {
                            slug
                        }
                    };
                    let mut key = base.clone();
                    let mut suffix = 2;
                    while used.contains(&key) {
                        key = format!("{base}_{suffix}");
                        suffix += 1;
                    }
                    used.push(key.clone());
                    input_to_nbt(input, &key, version)
                })
                .collect();
            root.put_list("inputs", inputs);
        }

        let exit_action = self
            .exit_action
            .as_ref()
            .map(|action| exit_action_to_nbt(action, version));

        match self.r#type.as_str() {
            "minecraft:notice" => {
                let button = self
                    .buttons
                    .first()
                    .cloned()
                    .unwrap_or_else(|| default_button("OK", "minecraft:ok"));
                root.put("action", button_to_nbt(&button, version));
            }
            "minecraft:confirmation" => {
                let yes = self
                    .buttons
                    .first()
                    .cloned()
                    .unwrap_or_else(|| default_button("Yes", "minecraft:yes"));
                let no = self
                    .buttons
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| default_button("No", "minecraft:no"));
                root.put("yes", button_to_nbt(&yes, version));
                root.put("no", button_to_nbt(&no, version));
            }
            "minecraft:dialog_list" => {
                let dialogs: Vec<NbtTag> = self
                    .links
                    .iter()
                    .map(|link| NbtTag::String(link.url.clone().into_boxed_str()))
                    .collect();
                if !dialogs.is_empty() {
                    root.put_list("dialogs", dialogs);
                }
                if let Some(exit_action) = exit_action {
                    root.put("exit_action", exit_action);
                }
            }
            "minecraft:server_links" => {
                if let Some(exit_action) = exit_action {
                    root.put("exit_action", exit_action);
                }
            }
            _ => {
                let actions: Vec<NbtTag> = if self.buttons.is_empty() {
                    vec![button_to_nbt(
                        &default_button("OK", "minecraft:ok"),
                        version,
                    )]
                } else {
                    self.buttons
                        .iter()
                        .map(|button| button_to_nbt(button, version))
                        .collect()
                };
                root.put_list("actions", actions);
                if let Some(exit_action) = exit_action {
                    root.put("exit_action", exit_action);
                }
            }
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::version::JavaMinecraftVersion;

    fn version() -> JavaMinecraftVersion {
        JavaMinecraftVersion::V_1_21_11
    }

    fn base(r#type: &str) -> Dialog {
        Dialog {
            r#type: r#type.to_string(),
            title: TextComponent::text("Title"),
            body: vec![],
            inputs: vec![],
            buttons: vec![],
            links: vec![],
            exit_action: None,
            after_action: None,
            can_close_with_escape: true,
            external_title: None,
        }
    }

    #[test]
    fn normalizes_plugin_after_action() {
        assert_eq!(normalize_after_action("peek"), "none");
        assert_eq!(normalize_after_action("pop"), "close");
        assert_eq!(
            normalize_after_action("wait_for_response"),
            "wait_for_response"
        );
    }

    #[test]
    fn notice_gets_default_action_and_normalized_after_action() {
        let mut dialog = base("minecraft:notice");
        dialog.after_action = Some("pop".to_string());
        let nbt = dialog.to_nbt(&version());
        assert_eq!(nbt.get_string("type"), Some("minecraft:notice"));
        assert_eq!(nbt.get_string("after_action"), Some("close"));
        assert_eq!(nbt.get_bool("can_close_with_escape"), Some(true));
        let action = nbt.get_compound("action").expect("notice action");
        assert!(action.get_compound("action").is_some());
    }

    #[test]
    fn none_after_action_disables_pause() {
        let mut dialog = base("minecraft:notice");
        dialog.after_action = Some("peek".to_string());
        let nbt = dialog.to_nbt(&version());
        assert_eq!(nbt.get_string("after_action"), Some("none"));
        assert_eq!(nbt.get_bool("pause"), Some(false));
    }

    #[test]
    fn confirmation_maps_first_two_buttons() {
        let mut dialog = base("minecraft:confirmation");
        dialog.buttons = vec![
            ActionButton {
                text: TextComponent::text("Yes"),
                tooltip: None,
                width: None,
                action: DialogAction::Custom {
                    id: "test:yes".to_string(),
                    payload: None,
                },
            },
            ActionButton {
                text: TextComponent::text("No"),
                tooltip: None,
                width: None,
                action: DialogAction::Custom {
                    id: "test:no".to_string(),
                    payload: None,
                },
            },
        ];
        let nbt = dialog.to_nbt(&version());
        let yes = nbt.get_compound("yes").expect("yes");
        let no = nbt.get_compound("no").expect("no");
        assert_eq!(
            yes.get_compound("action").and_then(|a| a.get_string("id")),
            Some("test:yes")
        );
        assert_eq!(
            no.get_compound("action").and_then(|a| a.get_string("id")),
            Some("test:no")
        );
    }

    #[test]
    fn inputs_get_unique_keys() {
        let mut dialog = base("minecraft:multi_action");
        dialog.inputs = vec![
            DialogInput::Boolean {
                label: TextComponent::text("Same label"),
                default_value: true,
            },
            DialogInput::Boolean {
                label: TextComponent::text("Same label"),
                default_value: false,
            },
            DialogInput::Text {
                label: TextComponent::text("Nick"),
                placeholder: TextComponent::text("..."),
                default_value: "x".to_string(),
            },
        ];
        let nbt = dialog.to_nbt(&version());
        let inputs = nbt.get_list("inputs").expect("inputs");
        let keys: Vec<_> = inputs
            .iter()
            .filter_map(|input| match input {
                NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .filter_map(|input| input.get_string("key"))
            .collect();
        assert_eq!(keys, vec!["same_label", "same_label_2", "nick"]);
    }

    #[test]
    fn dialog_list_uses_link_urls_as_dialog_ids() {
        let mut dialog = base("minecraft:dialog_list");
        dialog.links = vec![DialogLink {
            label: crate::Label::BuiltIn(crate::LinkType::Website),
            url: "minecraft:quick_actions".to_string(),
        }];
        let nbt = dialog.to_nbt(&version());
        let dialogs = nbt.get_list("dialogs").expect("dialogs");
        assert_eq!(dialogs[0].extract_string(), Some("minecraft:quick_actions"));
    }

    #[test]
    fn multi_action_without_buttons_gets_default_action() {
        let dialog = base("minecraft:multi_action");
        let nbt = dialog.to_nbt(&version());
        let actions = nbt.get_list("actions").expect("actions");
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn text_input_uses_vanilla_fields() {
        let mut dialog = base("minecraft:multi_action");
        dialog.inputs = vec![DialogInput::Text {
            label: TextComponent::text("Nick"),
            placeholder: TextComponent::text("ignored"),
            default_value: "x".to_string(),
        }];
        let nbt = dialog.to_nbt(&version());
        let inputs = nbt.get_list("inputs").expect("inputs");
        let NbtTag::Compound(input) = &inputs[0] else {
            panic!("input must be a compound");
        };
        assert_eq!(input.get_string("initial"), Some("x"));
        assert_eq!(input.get_int("max_length"), Some(32));
        assert!(input.get("placeholder").is_none());
    }

    #[test]
    fn single_option_entries_have_ids_and_selected_initial() {
        let mut dialog = base("minecraft:multi_action");
        dialog.inputs = vec![DialogInput::SingleOption {
            label: TextComponent::text("Mode"),
            options: vec![
                TextComponent::text("Survival"),
                TextComponent::text("Creative"),
            ],
            initial_index: 1,
        }];
        let nbt = dialog.to_nbt(&version());
        let inputs = nbt.get_list("inputs").expect("inputs");
        let NbtTag::Compound(input) = &inputs[0] else {
            panic!("input must be a compound");
        };
        let options = input.get_list("options").expect("options");
        assert_eq!(options.len(), 2);
        let NbtTag::Compound(first) = &options[0] else {
            panic!("option must be a compound");
        };
        let NbtTag::Compound(second) = &options[1] else {
            panic!("option must be a compound");
        };
        assert_eq!(first.get_string("id"), Some("survival"));
        assert_eq!(second.get_string("id"), Some("creative"));
        assert_eq!(first.get_bool("initial"), Some(false));
        assert_eq!(second.get_bool("initial"), Some(true));
        assert!(first.get("display").is_some());
        assert!(input.get_int("initial").is_none());
    }

    #[test]
    fn dialog_writer_round_trips_through_nbt() {
        let mut dialog = base("minecraft:notice");
        dialog.after_action = Some("pop".to_string());
        let mut bytes = Vec::new();
        DialogNBT::from_dialog(&dialog)
            .write_packet_data(&mut bytes, &version())
            .expect("write dialog");
        let mut cursor = std::io::Cursor::new(&bytes);
        let mut reader = NbtReadHelperJava::new(NbtStreamReader(&mut cursor));
        let tag = NbtTag::deserialize(&mut reader).expect("read dialog");
        assert_eq!(cursor.position() as usize, bytes.len());
        let NbtTag::Compound(root) = tag else {
            panic!("dialog root must be a compound");
        };
        assert_eq!(root.get_string("type"), Some("minecraft:notice"));
        assert_eq!(root.get_string("after_action"), Some("close"));
        assert!(root.get_compound("action").is_some());
    }

    #[test]
    fn string_payload_is_accepted() {
        let mut bytes = vec![0x08, 0x00, 0x05];
        bytes.extend_from_slice(b"hello");
        assert_eq!(
            parse_nbt(&bytes),
            Some(NbtTag::String("hello".to_string().into_boxed_str()))
        );
    }

    #[test]
    fn custom_action_writes_payload_not_additions() {
        let mut bytes = vec![0x08, 0x00, 0x05];
        bytes.extend_from_slice(b"hello");
        let mut dialog = base("minecraft:multi_action");
        dialog.buttons = vec![ActionButton {
            text: TextComponent::text("Run"),
            tooltip: None,
            width: None,
            action: DialogAction::Custom {
                id: "test:run".to_string(),
                payload: Some(bytes),
            },
        }];
        let nbt = dialog.to_nbt(&version());
        let actions = nbt.get_list("actions").expect("actions");
        let NbtTag::Compound(action) = &actions[0] else {
            panic!("action must be a compound");
        };
        let action = action.get_compound("action").expect("action body");
        assert_eq!(
            action.get("payload"),
            Some(&NbtTag::String("hello".to_string().into_boxed_str()))
        );
        assert!(action.get("additions").is_none());
    }

    #[test]
    fn named_payload_is_parsed() {
        let compound = {
            let mut c = NbtCompound::new();
            c.put_string("src", "qa".to_string());
            c
        };
        let named = Nbt::new("additions".to_string(), compound).write().to_vec();
        let unnamed = {
            let mut c = NbtCompound::new();
            c.put_string("src", "qa".to_string());
            Nbt::from(c).write_unnamed().to_vec()
        };
        for bytes in [named, unnamed] {
            match parse_nbt(&bytes) {
                Some(NbtTag::Compound(parsed)) => {
                    assert_eq!(parsed.get_string("src"), Some("qa"));
                }
                other => panic!("unexpected parse result: {other:?}"),
            }
        }
    }
}
