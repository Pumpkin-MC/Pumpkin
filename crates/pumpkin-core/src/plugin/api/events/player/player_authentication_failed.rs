use bytes::Bytes;
use pumpkin_macros::Event;
use pumpkin_util::text::TextComponent;
use std::net::SocketAddr;
use uuid::Uuid;

/// An event that occurs when no session server confirms a joining Java player and at least one
/// answers that it does not know them.
///
/// A blocking handler can take over the login through `decision`. Every
/// [`LoginDecision::Query`] fires the event again with the client's `answer`.
///
/// If a blocking handler fails, the login is denied whatever the others decided.
///
/// With fallback session servers configured, one that does not know the player is enough, even if
/// the others are unreachable. The event does not fire when none of them gives that answer, or
/// behind a proxy, which authenticates the players itself.
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PlayerAuthenticationFailedEvent {
    /// Identifies the connection across the events of one login.
    pub connection_id: u64,

    /// The username sent by the client. It is not verified.
    pub player_name: String,

    /// The UUID sent by the client. It is not verified.
    pub player_uuid: Uuid,

    /// The remote IP address.
    pub ip_address: SocketAddr,

    /// The hash both sides derive from this connection's encryption keys. A client that signs it
    /// proves its identity to this connection only, so the signature cannot be replayed.
    pub server_hash: String,

    /// The client's answer to the last query, `None` when the event first fires.
    pub answer: Option<LoginQueryAnswer>,

    /// What happens to the login. Starts as [`LoginDecision::Deny`] each time.
    #[event(writable)]
    pub decision: LoginDecision,

    /// The kick message if the login is denied.
    #[event(writable)]
    pub kick_message: TextComponent,
}

/// A client's answer to a [`LoginDecision::Query`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginQueryAnswer {
    /// The channel of the query.
    pub channel: String,
    /// `None` when the client does not know the channel.
    pub data: Option<Bytes>,
}

/// What a plugin does with a login the session server rejected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginDecision {
    /// Kick the player.
    Deny,
    /// Send a login plugin request and wait for the answer. Clients from 26.4 on are not
    /// encrypted yet at this point, so neither may contain secrets.
    Query { channel: String, data: Bytes },
    /// Let the player in with this identity. Bans, the whitelist and the other join checks
    /// still apply.
    Accept { uuid: Uuid, name: String },
}
