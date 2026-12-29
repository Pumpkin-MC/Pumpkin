//! Types used by event payloads. Only the declaring alias requests generated conversions.
use pumpkin_macros::api;

#[api(import = "event", generate_from)]
pub type PlayerFishState = pumpkin_core::plugin::api::events::player::fish::PlayerFishState;
#[api(import = "event", generate_from)]
pub type InteractAction =
    pumpkin_core::plugin::api::events::player::player_interact_event::InteractAction;
#[api(import = "event", generate_from)]
pub type TargetReason = pumpkin_core::plugin::api::events::entity::entity_target::TargetReason;
#[api(import = "event", generate_from)]
pub type EntityInteractionAction = pumpkin_protocol::java::server::play::ActionType;
#[api(import = "event", generate_from)]
pub type ServerLoadType = pumpkin_core::plugin::api::events::server::server_load::LoadType;
#[api(import = "event", generate_from)]
pub type InventoryAction =
    pumpkin_core::plugin::api::events::player::inventory_interact::InventoryAction;
#[api(import = "event", generate_from)]
pub type InventoryTarget =
    pumpkin_core::plugin::api::events::player::inventory_interact::InventoryTarget;
#[api(import = "event", generate_from)]
pub type InventoryCloseReason =
    pumpkin_core::plugin::api::events::player::inventory_close::InventoryCloseReason;
#[api(import = "event", generate_from)]
pub type InventoryDragType =
    pumpkin_core::plugin::api::events::inventory::inventory_drag::InventoryDragType;
#[api(import = "event", generate_from)]
pub type InventoryChangeCause =
    pumpkin_core::plugin::api::events::inventory::inventory_contents_change::InventoryChangeCause;
#[api(import = "event", generate_from)]
pub type TeleportCause = pumpkin_core::plugin::api::events::player::player_teleport::TeleportCause;
#[api(import = "event")]
pub type JavaConnectionState = pumpkin_protocol::ConnectionState;
#[api(import = "common")]
pub type ClickType = pumpkin_inventory::screen_handler::ClickType;
#[api(import = "common")]
pub type GameMode = pumpkin_util::GameMode;
#[api(import = "common")]
pub type Hand = pumpkin_util::Hand;
#[api(import = "damage-types")]
pub type DamageType = pumpkin_data::damage::DamageType;
#[api(import = "screens", generate_from)]
pub type Screen = pumpkin_data::screen::WindowType;
#[api(import = "player")]
pub type JavaMinecraftVersion = pumpkin_util::version::JavaMinecraftVersion;
#[api(import = "player")]
pub type BedrockMinecraftVersion = pumpkin_util::version::BedrockMinecraftVersion;
#[api(import = "world", generate_from)]
pub type BlockDirection = pumpkin_data::BlockDirection;
#[api(import = "java-dialogs", generate_from)]
pub type LinkType = pumpkin_protocol::LinkType;
