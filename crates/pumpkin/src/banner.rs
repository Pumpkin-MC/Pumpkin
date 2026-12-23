use std::io::{self, Write};

use pumpkin_config::logging::LoggingConfig;
use pumpkin_core::{GIT_HASH, GIT_HASH_FULL};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_util::text::{
    TextComponent,
    click::ClickEvent,
    color::{NamedColor, RGBColor},
};
use pumpkin_world::{CURRENT_BEDROCK_MC_PROTOCOL, CURRENT_BEDROCK_MC_VERSION};
use terminal_size::{Width, terminal_size};

use crate::dedicated_server::{CARGO_PKG_VERSION, DISCORD_URL, DONATE_URL, ISSUES_URL};

/// Truecolor half-block art, every line padded to the same width.
const ART: &str = include_str!("banner.ans");
/// Columns the art takes up, including the space in front of it.
const ART_WIDTH: usize = 31;
/// Leaves spare room, because terminals wrap printed lines again when they are made narrower.
const SIDE_BY_SIDE_WIDTH: usize = 120;
/// Art line the info starts next to.
const INFO_ROW: usize = 3;
const ORANGE: RGBColor = RGBColor::new(255, 135, 20);

/// The art is unreadable without colors or when its lines wrap.
pub fn should_print(config: &LoggingConfig) -> bool {
    config.enabled
        && config.banner
        && config.color
        && colored::control::SHOULD_COLORIZE.should_colorize()
        && console_width().is_none_or(|width| width >= ART_WIDTH)
}

fn console_width() -> Option<usize> {
    terminal_size().map(|(Width(width), _)| width.into())
}

pub fn print() {
    let info = info_lines();
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout);
    if console_width().is_some_and(|width| width >= SIDE_BY_SIDE_WIDTH) {
        for (index, art) in ART.lines().enumerate() {
            let text = index
                .checked_sub(INFO_ROW)
                .and_then(|row| info.get(row))
                .map_or("", String::as_str);
            let _ = writeln!(stdout, " {art}      {text}");
        }
    } else {
        for art in ART.lines() {
            let _ = writeln!(stdout, " {art}");
        }
        let _ = writeln!(stdout);
        for text in &info {
            let _ = writeln!(stdout, " {text}");
        }
    }
    let _ = writeln!(stdout);
}

fn info_lines() -> [String; 10] {
    let named = |text: &str, color| {
        TextComponent::text(text.to_string())
            .color_named(color)
            .to_pretty_console()
    };
    let protocol = |version: String| named(&version, NamedColor::DarkBlue);

    let commit = TextComponent::text(GIT_HASH)
        .color_named(NamedColor::Blue)
        .underlined()
        .click_event(ClickEvent::OpenUrl {
            url: format!("https://github.com/Pumpkin-MC/Pumpkin/commit/{GIT_HASH_FULL}").into(),
        })
        .to_pretty_console();

    [
        format!(
            "{} v{} ({commit})",
            TextComponent::text("Pumpkin")
                .color_rgb(ORANGE)
                .to_pretty_console(),
            named(CARGO_PKG_VERSION, NamedColor::Green),
        ),
        String::new(),
        format!(
            "{}    {} (Protocol {})",
            named("Java", NamedColor::Yellow),
            named(&CURRENT_MC_VERSION.to_string(), NamedColor::Green),
            protocol(CURRENT_MC_VERSION.protocol_version().to_string()),
        ),
        format!(
            "{} {} (Protocol {})",
            named("Bedrock", NamedColor::Gold),
            named(CURRENT_BEDROCK_MC_VERSION, NamedColor::Green),
            protocol(CURRENT_BEDROCK_MC_PROTOCOL.to_string()),
        ),
        String::new(),
        named(
            "Pumpkin is currently under heavy development!",
            NamedColor::DarkRed,
        ),
        String::new(),
        format!("{}   {ISSUES_URL}", named("Issues", NamedColor::DarkAqua)),
        format!("{}  {DISCORD_URL}", named("Discord", NamedColor::DarkBlue)),
        format!("{}   {DONATE_URL}", named("Donate", NamedColor::DarkPurple)),
    ]
}
