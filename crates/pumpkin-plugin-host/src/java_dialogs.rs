use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

#[api(import = "item-stack")]
pub type ItemStack = crate::item_stack::SharedStack;

/// Represents the layout and button configuration of a dialog.
#[api]
pub enum DialogType {
    /// A simple dialog with a single "OK" button.
    Notice,
    /// A dialog with "Yes" and "No" buttons.
    Confirmation,
    /// A scrollable list of custom buttons.
    MultiAction,
    /// A list of buttons that open other registered dialogs.
    DialogList,
    /// A dedicated menu for displaying server-related links.
    ServerLinks,
}

/// Represents an element in the main content area of a dialog.
#[api]
pub enum DialogBody {
    /// A simple text message.
    PlainMessage(TextComponent),
    /// A visual item display.
    Item(ItemStack),
}

/// Represents an interactive input control in a dialog.
#[api]
pub enum DialogInput {
    /// A checkbox for true/false states.
    Bool(DialogInputBool),
    /// A simple string input field.
    Text(DialogInputText),
    /// A slider for numerical input within a range.
    NumberRange(DialogInputNumberRange),
    /// A multiple-choice selection button.
    SingleOption(DialogInputSingleOption),
}

/// A checkbox input control.
#[api]
pub struct DialogInputBool {
    pub label: TextComponent,
    pub default_value: bool,
}

/// A text field input control.
#[api]
pub struct DialogInputText {
    pub label: TextComponent,
    pub placeholder: TextComponent,
    pub default_value: String,
}

/// A numerical range slider input control.
#[api]
pub struct DialogInputNumberRange {
    pub label: TextComponent,
    pub min_value: f32,
    pub max_value: f32,
    pub initial_value: f32,
    pub step: f32,
    pub label_format: Option<String>,
}

/// A multiple-choice selection input control.
#[api]
pub struct DialogInputSingleOption {
    pub label: TextComponent,
    pub options: Vec<TextComponent>,
    pub initial_index: u32,
}

/// Defines what happens after a dialog is closed.
#[api]
pub enum AfterAction {
    /// Returns the player to the previous screen (e.g., keeping an inventory open).
    Peek,
    /// Closes all open screens.
    Pop,
}

/// Represents a clickable button in a dialog.
#[api]
pub struct ActionButton {
    pub text: TextComponent,
    pub tooltip: Option<TextComponent>,
    pub width: Option<u32>,
    pub action: Action,
}

/// Represents an action triggered by a button click.
#[api]
pub enum Action {
    /// Opens an external URL.
    OpenUrl(String),
    /// Triggers a custom server-side callback with an ID and optional payload.
    CustomClick(CustomClickAction),
}

/// Represents a custom server-side action.
#[api]
pub struct CustomClickAction {
    /// A unique identifier for the action (sent back to the server).
    pub id: String,
    /// Optional binary data to send with the action.
    pub payload: Option<Vec<u8>>,
}

/// Represents a link displayed in a Java Edition dialog.
#[api]
pub struct Link {
    /// The label to display for the link.
    pub label: LinkLabel,
    /// The URL the link points to.
    pub url: String,
}

/// The label for a link, which can be a built-in type or custom text.
#[api]
pub enum LinkLabel {
    /// A built-in link type with a predefined icon/label.
    BuiltIn(LinkType),
    /// A custom text component label.
    Custom(TextComponent),
}

/// Built-in link types recognized by the Java Edition client.
#[api(mirror = "pumpkin_protocol::LinkType")]
pub enum LinkType {
    BugReport,
    CommunityGuidelines,
    Support,
    Status,
    Feedback,
    Community,
    Website,
    Forums,
    News,
    Announcements,
}

/// Represents a dialog shown to a Java Edition player.
#[api]
pub struct Dialog {
    /// The main title of the dialog.
    pub title: TextComponent,
    /// The layout type of the dialog.
    pub r#type: DialogType,
    /// A list of body elements to display in the main area.
    pub body: Vec<DialogBody>,
    /// A list of interactive input controls.
    pub inputs: Vec<DialogInput>,
    /// A list of clickable buttons (for multi-action and other types).
    pub buttons: Vec<ActionButton>,
    /// A list of links (primarily for server-links type).
    pub links: Vec<Link>,
    /// What to do after the dialog is closed.
    pub after_action: Option<AfterAction>,
    /// Whether the player can exit the dialog using the Esc key.
    pub can_close_with_escape: bool,
    /// The text shown on buttons that link to/open this dialog.
    pub external_title: Option<TextComponent>,
}
