//! Types used by event payloads. Aliases without a name get generated conversions;
//! named ones convert through handwritten `From` impls in the Wasm host.
use pumpkin_macros::api;

#[api(import = "event")]
pub type PlayerFishState = pumpkin_core::plugin::api::events::player::fish::PlayerFishState;
#[api(import = "event")]
pub type InteractAction =
    pumpkin_core::plugin::api::events::player::player_interact_event::InteractAction;
#[api(import = "event")]
pub type TargetReason = pumpkin_core::plugin::api::events::entity::entity_target::TargetReason;
#[api(import = "event")]
pub type EntityInteractionAction = pumpkin_protocol::java::server::play::ActionType;
#[api(import = "event")]
pub type ServerLoadType = pumpkin_core::plugin::api::events::server::server_load::LoadType;
#[api(import = "event")]
pub type TeleportCause = pumpkin_core::plugin::api::events::player::player_teleport::TeleportCause;
#[api(import = "event", name = "java-connection-state")]
pub type JavaConnectionState = pumpkin_protocol::ConnectionState;
#[api(import = "common", name = "click-type")]
pub type ClickType = pumpkin_inventory::screen_handler::ClickType;
#[api(import = "common", name = "game-mode", structural)]
pub type GameMode = pumpkin_util::GameMode;
#[api(import = "common", name = "hand", structural)]
pub type Hand = pumpkin_util::Hand;
#[api(import = "damage-types", name = "damage-type")]
pub type DamageType = pumpkin_data::damage::DamageType;
#[api(import = "screens")]
pub type Screen = pumpkin_data::screen::WindowType;
#[api(import = "player", name = "java-minecraft-version", structural)]
pub type JavaMinecraftVersion = pumpkin_util::version::JavaMinecraftVersion;
#[api(import = "player", name = "bedrock-minecraft-version")]
pub type BedrockMinecraftVersion = pumpkin_util::version::BedrockMinecraftVersion;
#[api(import = "world")]
pub type BlockDirection = pumpkin_data::BlockDirection;
#[api(import = "java-dialogs")]
pub type LinkType = pumpkin_protocol::LinkType;
