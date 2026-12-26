//! Deferred verdicts for the currently dispatched player login event.
use pumpkin_core::server::login_admission::PendingLoginAdmission;
use pumpkin_macros::api;

pub const API_SINCE: &str = "0.3.0";
#[api(import = "player")]
pub type Player = std::sync::Arc<pumpkin_core::entity::player::Player>;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

pub struct PendingAdmission(pub PendingLoginAdmission);

#[api(resource)]
impl PendingAdmission {
    /// Whether this connection still awaits a verdict.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.0.is_pending()
    }
}

/// Defers admission once during this player's login event.
#[api]
#[must_use]
pub fn defer(player: &Player) -> Option<PendingAdmission> {
    player.defer_login_admission().map(PendingAdmission)
}

/// Consumes the pending verdict; false means the connection stopped waiting.
#[api]
#[must_use]
pub fn resolve(admission: PendingAdmission, verdict: Result<(), TextComponent>) -> bool {
    admission.0.resolve(verdict)
}
