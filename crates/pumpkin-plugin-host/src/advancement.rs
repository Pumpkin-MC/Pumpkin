use pumpkin_macros::api;

pub const API_SINCE: &str = "0.1.0";

#[api(resource = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

/// Frame type for an advancement.
#[api]
pub enum FrameType {
    Task,
    Challenge,
    Goal,
}

/// Display information for an advancement.
#[api]
pub struct AdvancementDisplay {
    pub title: TextComponent,
    pub description: TextComponent,
    pub frame: FrameType,
    pub show_toast: bool,
    pub hidden: bool,
    pub announce_to_chat: bool,
    pub background: Option<String>,
    pub x: f32,
    pub y: f32,
}

/// Detailed information about an advancement.
#[api]
pub struct AdvancementInfo {
    pub id: String,
    pub parent_id: Option<String>,
    pub criteria: Vec<String>,
    pub display: Option<AdvancementDisplay>,
}

/// Represents progress of an advancement for a player.
#[api]
pub struct AdvancementProgress {
    pub advancement_id: String,
    pub done: bool,
    pub awarded_criteria: Vec<String>,
    pub remaining_criteria: Vec<String>,
}

impl From<pumpkin_data::advancement_data::FrameType> for FrameType {
    fn from(frame: pumpkin_data::advancement_data::FrameType) -> Self {
        use pumpkin_data::advancement_data::FrameType as Data;
        match frame {
            Data::Task => Self::Task,
            Data::Challenge => Self::Challenge,
            Data::Goal => Self::Goal,
        }
    }
}

impl From<&'static pumpkin_data::Advancement> for AdvancementInfo {
    fn from(advancement: &'static pumpkin_data::Advancement) -> Self {
        Self {
            id: advancement.id.to_string(),
            parent_id: advancement.parent.as_ref().map(ToString::to_string),
            criteria: advancement
                .criteria
                .iter()
                .map(ToString::to_string)
                .collect(),
            display: advancement.display.map(|display| AdvancementDisplay {
                title: display.get_title(),
                description: display.get_description(),
                frame: display.frame_type.into(),
                show_toast: display.show_toast,
                hidden: display.hidden,
                announce_to_chat: display.announce_to_chat,
                background: display.background_texture.map(ToString::to_string),
                x: display.x,
                y: display.y,
            }),
        }
    }
}

#[must_use]
pub fn find_advancement(id: &str) -> Option<&'static pumpkin_data::Advancement> {
    pumpkin_data::Advancement::from_name(id)
        .or_else(|| pumpkin_data::Advancement::from_minecraft_name(id))
        .or_else(|| {
            id.strip_prefix("minecraft:")
                .and_then(pumpkin_data::Advancement::from_name)
        })
}
