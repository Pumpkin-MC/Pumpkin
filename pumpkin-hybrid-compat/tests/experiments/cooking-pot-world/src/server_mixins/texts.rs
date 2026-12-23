//! Minecraft's text components (`Component`, `Style`, `ClickEvent`, `HoverEvent`), as Pumpkin's
//! `TextComponent`: a translatable text goes to the client as its key, for the client's language,
//! and only `getString` resolves it, in the English of vanilla and of the mods' JARs.

use super::{JARS, MODULE, Object, add, argument, collective, constant};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_hybrid_compat::aot::general_runtime::{
    array_list, boolean, list_push, read_array, read_double, read_float, read_integer, read_string, string,
};
use pumpkin_java_multiversion::legacy::text as wire;
use pumpkin_nbt::{deserializer::NbtReadHelperJava, tag::NbtTag};
use pumpkin_util::{
    text::{
        TextComponent, TextComponentBase, TextContent,
        click::ClickEvent,
        color::{Color, RGBColor},
        hover::HoverEvent,
        style::Style,
    },
    translation::{Locale, get_translation},
    version::JavaMinecraftVersion,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::OnceLock};

/// A text of the module: `MutableComponent`'s `append` and `setStyle` change it in place.
pub(super) type Text = Rc<RefCell<TextComponent>>;

pub(super) fn text(component: TextComponent) -> Object {
    Object::Text(Rc::new(RefCell::new(component)))
}

pub(super) fn literal(plain: impl Into<String>) -> Object {
    text(TextComponent::text(plain.into()))
}

/// The component a word of the module holds.
pub(super) fn read(word: i64) -> Option<TextComponent> {
    match argument(word)? {
        Object::Text(text) => Some(text.borrow().clone()),
        _ => None,
    }
}

/// The version whose texts this instance reads and writes.
pub(super) fn version() -> JavaMinecraftVersion {
    static VERSION: OnceLock<JavaMinecraftVersion> = OnceLock::new();
    *VERSION.get_or_init(|| {
        crate::multiversion::pinned().ok().flatten().map_or(CURRENT_MC_VERSION, |(_, version)| version)
    })
}

/// The mods' English texts, which Fabric's resource loader gives to the server's `Language`.
fn mod_language(key: &str) -> Option<&'static str> {
    static LANGUAGE: OnceLock<HashMap<String, String>> = OnceLock::new();
    if LANGUAGE.get().is_none() {
        let mut texts = HashMap::new();
        for bytes in JARS.get()?.iter().flat_map(|jar| super::resources::languages(jar)) {
            let read: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&bytes).unwrap_or_default();
            texts.extend(read.into_iter().filter_map(|(key, value)| Some((key, value.as_str()?.to_owned()))));
        }
        let _ = LANGUAGE.set(texts);
    }
    LANGUAGE.get()?.get(key).map(String::as_str)
}

/// `Language.getOrDefault(key)` with its values; `None` for a key no language has.
pub(super) fn translate(key: &str, values: &[String]) -> Option<String> {
    if let Some(pattern) = mod_language(key) {
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        return Some(collective::format(pattern, &values));
    }
    let namespaced = format!("minecraft:{key}");
    let pattern = get_translation(&namespaced, Locale::EnUs);
    if pattern != namespaced.to_lowercase() {
        let values: Vec<&str> = values.iter().map(String::as_str).collect();
        return Some(collective::format(&pattern, &values));
    }
    let text = collective::translate(key, values);
    (text != key).then_some(text)
}

/// `Component.getString()`.
pub(super) fn plain(component: &TextComponentBase) -> String {
    let mut out = match &*component.content {
        TextContent::Translate { translate: key, fallback, with, .. } => {
            let values: Vec<String> = with.iter().map(plain).collect();
            translate(key, &values)
                .or_else(|| {
                    let values: Vec<&str> = values.iter().map(String::as_str).collect();
                    Some(collective::format(fallback.as_deref()?, &values))
                })
                .unwrap_or_else(|| key.to_string())
        }
        _ => TextComponent(TextComponentBase { extra: Vec::new(), ..component.clone() }).get_text(),
    };
    component.extra.iter().for_each(|child| out.push_str(&plain(child)));
    out
}

/// `String.valueOf` of a value the module gives a text.
pub(super) fn shown(word: i64) -> String {
    if word == 0 {
        return "null".to_owned();
    }
    if let Some(text) = read_string(word) {
        return text;
    }
    if let Some(value) = read_integer(word) {
        return value.to_string();
    }
    if let Some(value) = read_double(word) {
        return format!("{value:?}");
    }
    if let Some(value) = read_float(word) {
        return format!("{value:?}");
    }
    if let Some(text) = read(word) {
        return plain(&text.0);
    }
    const VALUE_OF: (&str, &str, &str) = ("java/lang/String", "valueOf", "(Ljava/lang/Object;)Ljava/lang/String;");
    MODULE
        .get()
        .filter(|module| module.has(VALUE_OF.0, VALUE_OF.1, VALUE_OF.2))
        .and_then(|module| module.call(VALUE_OF.0, VALUE_OF.1, VALUE_OF.2, &[word]).ok())
        .filter(|(status, _)| *status == 0)
        .and_then(|(_, word)| read_string(word))
        .unwrap_or_else(|| "null".to_owned())
}

/// The component as network NBT of this instance's version.
pub(super) fn to_bytes(component: &TextComponent) -> Vec<u8> {
    wire::encode(component, &version()).into_vec()
}

/// A component from network NBT, and how many bytes it takes.
// shortcut: events in the names before 1.21.5 (`clickEvent`) are not read; upgrade them when a
// client's packet or a mod's data has them.
pub(super) fn from_bytes(bytes: &[u8]) -> Option<(Object, u64)> {
    let mut cursor = std::io::Cursor::new(bytes);
    let tag = NbtTag::deserialize(&mut NbtReadHelperJava::new(&mut cursor)).ok()?;
    let component = TextComponent::try_from_nbt(&tag).ok()?;
    Some((text(component), cursor.position()))
}

pub(super) fn to_nbt(component: &TextComponent) -> NbtTag {
    wire::to_nbt(component, &version())
}

fn style_of(word: i64) -> Option<Style> {
    match argument(word)? {
        Object::TextStyle(style) => Some(*style),
        _ => None,
    }
}

fn style(style: Style) -> i64 {
    add(Object::TextStyle(Box::new(style)))
}

/// `Style.applyFormat`: a colour takes the formats off only in `applyLegacyFormat`.
fn formatted(mut style: Style, id: u8) -> Style {
    match id {
        16 => style.obfuscated = Some(true),
        17 => style.bold = Some(true),
        18 => style.strikethrough = Some(true),
        19 => style.underlined = Some(true),
        20 => style.italic = Some(true),
        21 => return Style::default(),
        id => style.color = collective::named(id).map(Color::Named),
    }
    style
}

fn rgb(value: i32) -> Color {
    let [_, red, green, blue] = value.to_be_bytes();
    Color::Rgb(RGBColor::new(red, green, blue))
}

fn flag(word: i64) -> Option<bool> {
    (word != 0).then(|| boolean(true) == Some(word))
}

fn click(action: &str, value: String) -> Option<ClickEvent> {
    let value = value.into();
    Some(match action {
        "OPEN_URL" => ClickEvent::OpenUrl { url: value },
        "OPEN_FILE" => ClickEvent::OpenFile { path: value },
        "RUN_COMMAND" => ClickEvent::RunCommand { command: value },
        "SUGGEST_COMMAND" => ClickEvent::SuggestCommand { command: value },
        "CHANGE_PAGE" => ClickEvent::ChangePage { page: value.parse().ok()? },
        "COPY_TO_CLIPBOARD" => ClickEvent::CopyToClipboard { value },
        _ => return None,
    })
}

fn translatable(key: String, fallback: Option<String>, values: i64) -> Option<TextComponent> {
    let with = if values == 0 { Vec::new() } else { read_array(values)? };
    let with = with
        .into_iter()
        .map(|word| read(word).unwrap_or_else(|| TextComponent::text(shown(word))).0)
        .collect();
    Some(TextComponent::from_content(TextContent::Translate {
        translate: key.into(),
        bedrock_translate: None,
        fallback: fallback.map(Into::into),
        with,
    }))
}

/// `Component.toFlatList(style)`: each part with its whole style, as a list of literals.
fn flat(component: &TextComponentBase, base: &Style, out: &mut Vec<TextComponent>) {
    let style = component.style.as_ref().clone().over(base.clone());
    let own = plain(&TextComponentBase { extra: Vec::new(), ..component.clone() });
    if !own.is_empty() {
        let mut part = TextComponent::text(own);
        *part.0.style = style.clone();
        out.push(part);
    }
    component.extra.iter().for_each(|child| flat(child, &style, out));
}

/// The slots of texts; `None` for one of another class.
pub(super) fn serve(
    (full_class, class, name, descriptor): (&str, &str, &str, &str),
    this: Option<&Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    if !full_class.starts_with("net/minecraft/") && class != "Object" {
        return None;
    }
    let mine = match this {
        Some(Object::Text(text)) => Some(text),
        _ => None,
    };
    Some(match (class, name) {
        ("Component", "literal" | "nullToEmpty") => Some(add(literal(read_string(arguments[0]).unwrap_or_default()))),
        ("Component", "empty") => Some(add(literal(""))),
        ("Component", "translatable") => (|| {
            let values = arguments.get(1).copied().unwrap_or(0);
            Some(add(text(translatable(read_string(arguments[0])?, None, values)?)))
        })(),
        ("Component", "translatableWithFallback") => (|| {
            let values = arguments.get(2).copied().unwrap_or(0);
            Some(add(text(translatable(read_string(arguments[0])?, read_string(arguments[1]), values)?)))
        })(),
        ("Component", "keybind") => read_string(arguments[0]).map(|key| add(text(TextComponent::keybind(key)))),
        ("Component" | "MutableComponent" | "FormattedText", "instanceof") => Some(mine.is_some().into()),
        ("Component" | "MutableComponent" | "FormattedText", "getString") if descriptor == "()Ljava/lang/String;" => {
            mine.map(|text| string(&plain(&text.borrow().0)))
        }
        ("Component" | "MutableComponent", "copy") => mine.map(|component| add(text(component.borrow().clone()))),
        // The contents alone.
        ("Component" | "MutableComponent", "plainCopy") => mine.map(|component| {
            add(text(TextComponent::from_content(component.borrow().0.content.as_ref().clone())))
        }),
        ("Component" | "MutableComponent", "getStyle") => mine.map(|text| style(text.borrow().0.style.as_ref().clone())),
        ("Component" | "MutableComponent", "getSiblings" | "toFlatList") => (|| {
            let component = mine?.borrow().0.clone();
            let mut parts = Vec::new();
            if name == "getSiblings" {
                parts.extend(component.extra.into_iter().map(TextComponent));
            } else {
                let base = arguments.first().map_or(Some(Style::default()), |&word| style_of(word))?;
                flat(&component, &base, &mut parts);
            }
            let list = array_list()?;
            for part in parts {
                list_push(list, add(text(part)))?;
            }
            Some(list)
        })(),
        ("MutableComponent", "append") => (|| {
            let mine = mine?;
            // shortcut: a text appended and changed later keeps what it had here; Java's shows
            // the change. Keep the children as `Text` when a mod relies on it.
            let child = match read_string(arguments[0]) {
                Some(plain) => TextComponent::text(plain),
                None => read(arguments[0])?,
            };
            mine.borrow_mut().0.extra.push(child.0);
            Some(add(Object::Text(mine.clone())))
        })(),
        ("MutableComponent", "setStyle" | "withStyle" | "withColor") => (|| {
            let mine = mine?;
            let before = mine.borrow().0.style.as_ref().clone();
            let parameter = descriptor.split_once(')')?.0;
            let after = match parameter {
                "(Lnet/minecraft/network/chat/Style;" if name == "setStyle" => style_of(arguments[0])?,
                "(Lnet/minecraft/network/chat/Style;" => style_of(arguments[0])?.over(before),
                "(I" => Style { color: Some(rgb(arguments[0] as i32)), ..before },
                "(Lnet/minecraft/ChatFormatting;" => match argument(arguments[0])? {
                    Object::Formatting(id) => formatted(before, id),
                    _ => return None,
                },
                "([Lnet/minecraft/ChatFormatting;" => {
                    let mut style = before;
                    for word in read_array(arguments[0])? {
                        let Object::Formatting(id) = argument(word)? else { return None };
                        style = formatted(style, id);
                    }
                    style
                }
                "(Ljava/util/function/UnaryOperator;" => {
                    let (status, word) = MODULE.get()?.run_lambda(arguments[0], &[style(before)])?.ok()?;
                    if status != 0 {
                        return None;
                    }
                    style_of(word)?
                }
                _ => return None,
            };
            *mine.borrow_mut().0.style = after;
            Some(add(Object::Text(mine.clone())))
        })(),
        ("Component" | "MutableComponent", "getContents") => mine.map(|component| {
            let component = component.borrow();
            match &*component.0.content {
                TextContent::Text { text } if text.is_empty() => empty_contents(),
                _ => add(Object::TextContents(format!("{:?}", component.0.content))),
            }
        }),
        ("PlainTextContents" | "PlainTextContents$LiteralContents", "static.EMPTY") => Some(empty_contents()),
        ("Style", "static.EMPTY") => Some(style(Style::default())),
        ("Style", "instanceof") => Some(matches!(this, Some(Object::TextStyle(_))).into()),
        ("Style", _) => (|| {
            let Some(Object::TextStyle(mine)) = this else { return None };
            let mut changed = mine.as_ref().clone();
            match name {
                "withColor" => {
                    changed.color = if descriptor.starts_with("(I)") {
                        Some(rgb(arguments[0] as i32))
                    } else if arguments[0] == 0 {
                        None
                    } else {
                        match argument(arguments[0])? {
                            Object::TextColor(value) => Some(rgb(value)),
                            Object::Formatting(id) => collective::named(id).map(Color::Named),
                            _ => return None,
                        }
                    }
                }
                "withBold" => changed.bold = flag(arguments[0]),
                "withItalic" => changed.italic = flag(arguments[0]),
                "withUnderlined" => changed.underlined = flag(arguments[0]),
                "withStrikethrough" => changed.strikethrough = flag(arguments[0]),
                "withObfuscated" => changed.obfuscated = flag(arguments[0]),
                "withInsertion" => changed.insertion = read_string(arguments[0]),
                "withFont" => {
                    changed.font = match argument(arguments[0]) {
                        Some(Object::Identifier(id)) => Some(id),
                        None if arguments[0] == 0 => None,
                        _ => return None,
                    }
                }
                "withClickEvent" => {
                    changed.click_event = match argument(arguments[0]) {
                        Some(Object::Click(event)) => Some(*event),
                        None if arguments[0] == 0 => None,
                        _ => return None,
                    }
                }
                "withHoverEvent" => {
                    changed.hover_event = match argument(arguments[0]) {
                        Some(Object::Hover(event)) => Some(*event),
                        None if arguments[0] == 0 => None,
                        _ => return None,
                    }
                }
                "applyFormat" => match argument(arguments[0])? {
                    Object::Formatting(id) => changed = formatted(changed, id),
                    _ => return None,
                },
                "applyTo" => changed = changed.over(style_of(arguments[0])?),
                "isEmpty" => return Some(changed.is_empty().into()),
                "isBold" => return Some((changed.bold == Some(true)).into()),
                "isItalic" => return Some((changed.italic == Some(true)).into()),
                "getColor" => {
                    return Some(match changed.color {
                        Some(Color::Rgb(c)) => add(Object::TextColor(i32::from_be_bytes([0, c.red, c.green, c.blue]))),
                        Some(Color::Named(named)) => {
                            let c = named.to_rgb();
                            add(Object::TextColor(i32::from_be_bytes([0, c.red, c.green, c.blue])))
                        }
                        _ => 0,
                    });
                }
                _ => return None,
            }
            Some(style(changed))
        })(),
        ("TextColor", "fromRgb") => Some(add(Object::TextColor(arguments[0] as i32))),
        ("TextColor", "instanceof") => Some(matches!(this, Some(Object::TextColor(_))).into()),
        ("TextColor", "getValue" | "formatValue") => match this {
            Some(Object::TextColor(value)) if name == "getValue" => Some(i64::from(*value)),
            Some(Object::TextColor(value)) => Some(string(&format!("#{value:06X}"))),
            _ => None,
        },
        ("ClickEvent$Action" | "HoverEvent$Action", field) if field.starts_with("static.") => {
            let field = &field[7..];
            Some(constant(Object::TextAction(field.to_owned()), |known| {
                matches!(known, Object::TextAction(other) if other == field)
            }))
        }
        ("ClickEvent$Action" | "HoverEvent$Action", "instanceof") => Some(matches!(this, Some(Object::TextAction(_))).into()),
        ("ClickEvent", "<init>") => (|| {
            let Object::TextAction(action) = argument(arguments[0])? else { return None };
            Some(add(Object::Click(Box::new(click(&action, read_string(arguments[1])?)?))))
        })(),
        ("ClickEvent", "instanceof") => Some(matches!(this, Some(Object::Click(_))).into()),
        ("HoverEvent", "<init>") => match argument(arguments[1]) {
            Some(Object::Text(text)) => Some(add(Object::Hover(Box::new(HoverEvent::ShowText { value: vec![text.borrow().0.clone()] })))),
            Some(event @ Object::Hover(_)) => Some(add(event)),
            _ => None,
        },
        // shortcut: the stack's components are not in the tooltip; add them when a mod shows an
        // item whose name or data matters.
        ("HoverEvent$ItemStackInfo", "<init>") => (|| {
            super::items::with_stack(&argument(arguments[0])?, |stack| {
                add(Object::Hover(Box::new(HoverEvent::ShowItem {
                    id: super::items::normalize_id(stack.item.registry_key).into(),
                    count: Some(stack.item_count.into()),
                    components: None,
                })))
            })
        })(),
        ("HoverEvent$EntityTooltipInfo", "<init>") => (|| {
            let id = match argument(arguments[0])? {
                Object::EntityType(kind) => format!("minecraft:{}", kind.resource_name),
                Object::ModEntityType(index) => super::entities::key(index)?,
                _ => return None,
            };
            Some(add(Object::Hover(Box::new(HoverEvent::ShowEntity {
                id: id.into(),
                uuid: shown(arguments[1]).into(),
                name: read(arguments[2]).map(|name| vec![name.0]),
            }))))
        })(),
        ("HoverEvent" | "HoverEvent$ItemStackInfo" | "HoverEvent$EntityTooltipInfo", "instanceof") => {
            Some(matches!(this, Some(Object::Hover(_))).into())
        }
        ("Component$Serializer", "toJson") => read(arguments[0]).map(|text| string(&wire::to_json(&text, &version()))),
        ("Component$Serializer", "fromJson") => (|| {
            Some(add(text(serde_json::from_str(&read_string(arguments[0])?).ok()?)))
        })(),
        ("ChatFormatting", "instanceof") => Some(matches!(this, Some(Object::Formatting(_))).into()),
        ("ChatFormatting", "isColor") => match this {
            Some(Object::Formatting(id)) => Some((*id < 16).into()),
            _ => None,
        },
        ("ChatFormatting", "stripFormatting") => Some(read_string(arguments[0]).map_or(0, |text| string(&stripped(&text)))),
        ("Object", "toString") => return mine.map(|text| Some(string(&plain(&text.borrow().0)))),
        _ => return None,
    })
}

fn empty_contents() -> i64 {
    constant(Object::TextContents(String::new()), |known| matches!(known, Object::TextContents(text) if text.is_empty()))
}

/// `ChatFormatting.stripFormatting`: without the `§` codes.
fn stripped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '§' && chars.next_if(|code| matches!(code.to_ascii_lowercase(), '0'..='9' | 'a'..='f' | 'k'..='o' | 'r')).is_some() {
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_resolve_only_when_read_as_a_string() {
        let name = TextComponent::from_content(TextContent::Translate {
            translate: "cobblemon.species.none.name".into(),
            bedrock_translate: None,
            fallback: Some("Hola %s".into()),
            with: vec![TextComponent::text("Ana").0],
        });
        let whole = TextComponent::text("[").add_child(name.clone()).add_text("]");
        assert_eq!(plain(&whole.0), "[Hola Ana]");
        let unknown = TextComponent::from_content(TextContent::Translate {
            translate: "Un.Known".into(),
            bedrock_translate: None,
            fallback: None,
            with: Vec::new(),
        });
        assert_eq!(plain(&unknown.0), "Un.Known");
        assert_eq!(plain(&TextComponent::translate("block.minecraft.stone", []).0), "Stone");
        let bytes = to_bytes(&whole);
        assert_eq!(from_bytes(&bytes).map(|(_, read)| read), Some(bytes.len() as u64));
        assert_eq!(stripped("§aHola§z §Lya"), "Hola§z ya");
    }
}
