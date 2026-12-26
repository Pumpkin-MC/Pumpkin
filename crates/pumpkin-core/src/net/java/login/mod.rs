use arc_swap::ArcSwap;
use pumpkin_data::{packet::CURRENT_MC_VERSION, translation};
use pumpkin_protocol::{
    ConnectionState, Label, Link, LinkType,
    java::client::{
        config::{
            CConfigAddResourcePack, CConfigServerLinks, CFeatureFlags, CFinishConfig, CKnownPacks,
            CRegistryData, CUpdateTags,
        },
        login::{
            CApplyOptions, CEncryptionRequest, CLoginSuccess, CSetCompression, FLAG_COMPRESSION,
            FLAG_ENCRYPTION,
        },
    },
    java::server::login::{
        SEncryptionResponse, SLoginCookieResponse, SLoginPluginResponse, SLoginStart,
    },
};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;
use tracing::{debug, warn};
use uuid::Uuid;

use crate::{
    net::{
        EncryptionError, GameProfile, PacketHandlerResult,
        authentication::{self, AuthError},
        is_valid_player_name,
        java::pending::PendingConnection,
        offline_uuid,
        proxy::{bungeecord, velocity, vine},
    },
    server::{
        Server,
        session_key_exchange::{SERVER_NAME, SessionKeyExchange, StreamKeys},
    },
};

pub mod authentication_failed;
pub mod cookie_response;
pub mod encryption_response;
pub mod known_packs;
pub mod login_acknowledged;
pub mod login_start;
pub mod plugin_response;

#[cfg(test)]
mod tests;
