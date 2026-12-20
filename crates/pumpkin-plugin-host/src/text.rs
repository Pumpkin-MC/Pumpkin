use pumpkin_macros::api;
use pumpkin_util::text::{
    click::ClickEvent,
    color::{self, Color},
    hover::HoverEvent,
};
use pumpkin_util::translation::Locale;
use ref_cast::RefCast;
use std::borrow::Cow;

pub const API_SINCE: &str = "0.1.0";

#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;
#[api(import = "common", name = "named-color", structural)]
pub type NamedColor = color::NamedColor;
#[api(
    import = "common",
    name = "rgb-color",
    structural(red = "r", green = "g", blue = "b")
)]
pub type RgbColor = color::RGBColor;
#[api(
    import = "common",
    name = "argb-color",
    structural(alpha = "a", red = "r", green = "g", blue = "b")
)]
pub type ArgbColor = color::ARGBColor;

/// A borrowed view of the same component used by chat, items and boss bars.
#[repr(transparent)]
#[derive(RefCast)]
pub struct Text {
    component: TextComponent,
}

impl<'a> From<&'a TextComponent> for &'a Text {
    fn from(value: &'a TextComponent) -> Self {
        Text::ref_cast(value)
    }
}
impl<'a> From<&'a mut TextComponent> for &'a mut Text {
    fn from(value: &'a mut TextComponent) -> Self {
        Text::ref_cast_mut(value)
    }
}

#[api(resource = "text-component", mapped)]
impl Text {
    /// Creates literal text without interpreting formatting codes.
    #[must_use]
    pub fn text(plain: String) -> TextComponent {
        TextComponent::text(plain)
    }

    /// Creates a translation and consumes its substitution components in order.
    #[allow(deprecated)]
    #[must_use]
    pub fn translate(key: String, with: Vec<TextComponent>) -> TextComponent {
        TextComponent::translate(key, with)
    }

    /// Uses separate Java and Bedrock translation keys with the same owned arguments.
    #[allow(deprecated)]
    #[must_use]
    pub fn translate_cross(
        java_key: String,
        bedrock_key: String,
        with: Vec<TextComponent>,
    ) -> TextComponent {
        TextComponent::translate_cross(java_key, bedrock_key, with)
    }

    /// Displays the entity names selected by the selector with an optional separator.
    #[must_use]
    pub fn entity_names(selector: String, separator: Option<String>) -> TextComponent {
        TextComponent::entity_names(selector, separator)
    }

    /// Displays the client's binding for a key such as `key.jump`.
    #[must_use]
    pub fn keybind(keybind: String) -> TextComponent {
        TextComponent::keybind(keybind)
    }

    /// Consumes the arguments for a plugin translation. Unknown locales fall back to US English.
    #[must_use]
    pub fn custom(
        namespace: String,
        key: String,
        locale: &str,
        with: Vec<TextComponent>,
    ) -> TextComponent {
        TextComponent::custom(namespace, key, locale.parse().unwrap_or(Locale::EnUs), with)
    }

    /// Parses legacy formatting codes prefixed with §.
    #[must_use]
    pub fn from_legacy_string(input: &str) -> TextComponent {
        TextComponent::from_legacy_string(input)
    }

    /// Parses legacy formatting codes with an explicit prefix character.
    #[must_use]
    pub fn from_legacy_string_with_code(input: &str, code_symbol: char) -> TextComponent {
        TextComponent::from_legacy_string_with_code(input, code_symbol)
    }

    /// Parses Minecraft component JSON and reports invalid input or a full handle table.
    #[api(guest_allocation_error)]
    pub fn from_json(json: &str) -> Result<TextComponent, String> {
        serde_json::from_str(json).map_err(|error| error.to_string())
    }

    /// Serializes the component including its styles and children.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.component).unwrap_or_default()
    }

    /// Appends a child, taking ownership of its entire subtree.
    pub fn add_child(&mut self, child: TextComponent) {
        self.component.0.extra.push(child.0);
    }

    /// Appends literal text as a new child.
    pub fn add_text(&mut self, text: String) {
        self.add_child(TextComponent::text(text));
    }

    /// Returns plain text with translations resolved in US English.
    #[must_use]
    pub fn get_text(&self) -> String {
        self.component.clone().get_text()
    }

    /// Encodes the component as network NBT for the server's Java protocol version.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        self.component.encode().into_vec()
    }

    /// Renders the component for console output.
    #[must_use]
    pub fn to_pretty_console(&self) -> String {
        self.component.clone().to_pretty_console()
    }

    /// Sets a Minecraft palette color.
    pub fn color_named(&mut self, color: NamedColor) {
        self.component.0.style.color = Some(Color::Named(color));
    }

    /// Sets a custom RGB color.
    pub fn color_rgb(&mut self, color: RgbColor) {
        self.component.0.style.color = Some(Color::Rgb(color));
    }

    /// Colors successive characters using at least two palette colors.
    pub fn gradient_named(&mut self, colors: &[NamedColor]) {
        self.component = self.component.clone().gradient_named(colors);
    }

    /// Colors successive characters using at least two RGB colors.
    pub fn gradient(&mut self, colors: &[RgbColor]) {
        self.component = self.component.clone().gradient(colors);
    }

    /// Applies a rainbow across the characters.
    pub fn rainbow(&mut self) {
        self.component = self.component.clone().rainbow();
    }

    /// Overrides the inherited bold style.
    pub fn bold(&mut self, value: bool) {
        self.component.0.style.bold = Some(value);
    }

    /// Overrides the inherited italic style.
    pub fn italic(&mut self, value: bool) {
        self.component.0.style.italic = Some(value);
    }

    /// Overrides the inherited underlined style.
    pub fn underlined(&mut self, value: bool) {
        self.component.0.style.underlined = Some(value);
    }

    /// Overrides the inherited strikethrough style.
    pub fn strikethrough(&mut self, value: bool) {
        self.component.0.style.strikethrough = Some(value);
    }

    /// Overrides the inherited obfuscated style.
    pub fn obfuscated(&mut self, value: bool) {
        self.component.0.style.obfuscated = Some(value);
    }

    /// Sets the text inserted into chat on shift-click.
    pub fn insertion(&mut self, text: String) {
        self.component.0.style.insertion = Some(text);
    }

    /// Selects a font by resource location. Custom glyphs require the matching client resource pack.
    pub fn font(&mut self, font: String) {
        self.component.0.style.font = Some(font);
    }

    /// Sets the shadow color including its alpha channel.
    pub fn shadow_color(&mut self, color: ArgbColor) {
        self.component.0.style.shadow_color = Some(color);
    }

    /// Requests that the client open a URL on click.
    pub fn click_open_url(&mut self, url: String) {
        self.component.0.style.click_event = Some(ClickEvent::OpenUrl {
            url: Cow::Owned(url),
        });
    }

    /// Requests a local file on click. Clients can reject this action for server text.
    pub fn click_open_file(&mut self, path: String) {
        self.component.0.style.click_event = Some(ClickEvent::OpenFile {
            path: Cow::Owned(path),
        });
    }

    /// Requests that the player run a command on click.
    pub fn click_run_command(&mut self, command: String) {
        self.component.0.style.click_event = Some(ClickEvent::RunCommand {
            command: Cow::Owned(command),
        });
    }

    /// Fills the chat input without sending the command on click.
    pub fn click_suggest_command(&mut self, command: String) {
        self.component.0.style.click_event = Some(ClickEvent::SuggestCommand {
            command: Cow::Owned(command),
        });
    }

    /// Changes the current book page on click.
    pub fn click_change_page(&mut self, page: u32) {
        self.component.0.style.click_event = Some(ClickEvent::ChangePage { page });
    }

    /// Copies text to the clipboard on click.
    pub fn click_copy_to_clipboard(&mut self, text: String) {
        self.component.0.style.click_event = Some(ClickEvent::CopyToClipboard {
            value: Cow::Owned(text),
        });
    }

    /// Takes ownership of the text displayed in the tooltip.
    pub fn hover_show_text(&mut self, text: TextComponent) {
        self.component.0.style.hover_event = Some(HoverEvent::ShowText {
            value: vec![text.0],
        });
    }

    /// Displays an item tooltip for a registry ID such as `minecraft:stone`.
    pub fn hover_show_item(&mut self, item: String) {
        self.component.0.style.hover_event = Some(HoverEvent::ShowItem {
            id: Cow::Owned(item),
            count: None,
            components: None,
        });
    }

    /// Displays an entity tooltip and consumes its optional name.
    pub fn hover_show_entity(
        &mut self,
        entity_type: String,
        id: String,
        name: Option<TextComponent>,
    ) {
        self.component.0.style.hover_event = Some(HoverEvent::ShowEntity {
            id: Cow::Owned(entity_type),
            uuid: Cow::Owned(id),
            name: name.map(|name| vec![name.0]),
        });
    }
}
