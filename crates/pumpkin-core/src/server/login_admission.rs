use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pumpkin_util::text::TextComponent;
use tokio::sync::oneshot;

type Verdict = Result<(), TextComponent>;
const LOGIN_ADMISSION_TIMEOUT: Duration = Duration::from_secs(5);

/// A single-use verdict sender for a pending login.
pub struct PendingLoginAdmission(oneshot::Sender<Verdict>);

impl PendingLoginAdmission {
    /// Whether the connection still awaits this verdict.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        !self.0.is_closed()
    }

    /// Resolves this login attempt. Returns false if the connection stopped waiting.
    #[must_use]
    pub fn resolve(self, verdict: Verdict) -> bool {
        self.0.send(verdict).is_ok()
    }
}

#[derive(Default)]
enum State {
    #[default]
    Closed,
    Open,
    Deferred(oneshot::Receiver<Verdict>),
}

#[derive(Default)]
pub(crate) struct LoginAdmission(Mutex<State>);

impl LoginAdmission {
    pub(crate) fn open(&self) -> LoginAdmissionScope<'_> {
        *self.state() = State::Open;
        LoginAdmissionScope(self)
    }

    pub(crate) fn defer(&self) -> Option<PendingLoginAdmission> {
        let mut state = self.state();
        if !matches!(*state, State::Open) {
            return None;
        }
        let (sender, receiver) = oneshot::channel();
        *state = State::Deferred(receiver);
        Some(PendingLoginAdmission(sender))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub(crate) struct LoginAdmissionScope<'a>(&'a LoginAdmission);

impl LoginAdmissionScope<'_> {
    pub(crate) fn finish(self) -> Option<LoginAdmissionWait> {
        match std::mem::take(&mut *self.0.state()) {
            State::Deferred(receiver) => Some(LoginAdmissionWait(receiver)),
            _ => None,
        }
    }
}

impl Drop for LoginAdmissionScope<'_> {
    fn drop(&mut self) {
        *self.0.state() = State::Closed;
    }
}

pub(crate) struct LoginAdmissionWait(oneshot::Receiver<Verdict>);

impl LoginAdmissionWait {
    pub(crate) async fn verdict(self) -> Verdict {
        match tokio::time::timeout(LOGIN_ADMISSION_TIMEOUT, self.0).await {
            Ok(Ok(verdict)) => verdict,
            Ok(Err(_)) | Err(_) => Err(TextComponent::text(
                "Unable to verify your login status. Please try again.",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pending_admission_is_independent_of_other_connections() {
        let first = LoginAdmission::default();
        let first_scope = first.open();
        let first_reply = first.defer().unwrap();
        assert!(first.defer().is_none());
        let mut first_verdict = std::pin::pin!(first_scope.finish().unwrap().verdict());
        assert!(futures::poll!(&mut first_verdict).is_pending());
        assert!(first.defer().is_none());

        let second = LoginAdmission::default();
        let second_scope = second.open();
        let second_reply = second.defer().unwrap();
        assert!(second_reply.resolve(Ok(())));
        assert!(second_scope.finish().unwrap().verdict().await.is_ok());

        assert!(first_reply.resolve(Err(TextComponent::text("denied"))));
        assert_eq!(first_verdict.await.unwrap_err().get_text(), "denied");
    }

    #[tokio::test(start_paused = true)]
    async fn unresolved_admission_times_out_and_rejects_late_verdicts() {
        let admission = LoginAdmission::default();
        let scope = admission.open();
        let reply = admission.defer().unwrap();
        assert!(scope.finish().unwrap().verdict().await.is_err());
        assert!(!reply.resolve(Ok(())));
    }

    #[tokio::test]
    async fn cancelled_or_abandoned_admission_cannot_allow_a_connection() {
        let admission = LoginAdmission::default();
        let scope = admission.open();
        let reply = admission.defer().unwrap();
        drop(scope);
        assert!(!reply.is_pending());
        assert!(!reply.resolve(Ok(())));

        let scope = admission.open();
        let reply = admission.defer().unwrap();
        let wait = scope.finish().unwrap();
        drop(reply);
        assert!(wait.verdict().await.is_err());
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn deferred_simulated_spawns_recheck_name_before_insertion()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::{
            data::VanillaData,
            plugin::{BoxFuture, EventPriority, EventRwHandler, player::PlayerLoginEvent},
            server::Server,
        };
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
        use pumpkin_util::{GameMode, math::vector3::Vector3};
        use std::sync::Arc;

        #[derive(Default)]
        struct ApproveBoth(Mutex<Vec<PendingLoginAdmission>>);
        impl EventRwHandler<PlayerLoginEvent> for ApproveBoth {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut PlayerLoginEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    let mut pending = self.0.lock().unwrap();
                    pending.push(event.player.defer_login_admission().unwrap());
                    if pending.len() == 2 {
                        for reply in pending.drain(..) {
                            assert!(reply.resolve(Ok(())));
                        }
                    }
                })
            }
        }
        let folder = tempfile::tempdir()?;
        let mut advanced = AdvancedConfiguration::default();
        advanced.networking.bedrock.online_mode = false;
        let server = Server::new(
            BasicConfiguration {
                default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
                allow_nether: false,
                allow_end: false,
                ..Default::default()
            },
            advanced,
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        server
            .plugin_manager
            .register_blocking::<PlayerLoginEvent, _>(
                Arc::new(ApproveBoth::default()),
                EventPriority::Normal,
                None,
            );
        let position = Vector3::new(0.5, 64.0, 0.5);
        let (first, second) = futures::join!(
            server.spawn_simulated_player_with_persistence(
                &world,
                "AdmissionTest",
                position,
                GameMode::Survival,
                true
            ),
            server.spawn_simulated_player_with_persistence(
                &world,
                "AdmissionTest",
                position,
                GameMode::Survival,
                true
            ),
        );
        // Drain any disconnect queued by rejection before checking the surviving session.
        server.stop();
        server.shutdown().await;
        let admitted = server.get_all_players().len();
        assert_eq!(usize::from(first.is_ok()) + usize::from(second.is_ok()), 1);
        assert_eq!(admitted, 1);
        let winner = first
            .as_ref()
            .ok()
            .or_else(|| second.as_ref().ok())
            .ok_or("Expected one admitted session")?;
        assert!(winner.is_connected());
        let error = first
            .err()
            .or_else(|| second.err())
            .ok_or("Expected a duplicate name error")?;
        assert_eq!(error, "Player 'AdmissionTest' is already online");
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread")]
    async fn duplicate_java_uuid_is_rejected_at_insertion() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::{
            data::VanillaData,
            entity::player::Player,
            net::{
                ClientPlatform, GameProfile, PacketRateLimiter, PlayerConfig,
                java::{JavaClient, pending::PendingConnection},
            },
            server::Server,
        };
        use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
        use pumpkin_util::GameMode;
        use std::{
            net::{Ipv4Addr, SocketAddr},
            sync::Arc,
        };

        let folder = tempfile::tempdir()?;
        let server = Server::new(
            BasicConfiguration {
                default_level_name: folder.path().join("world").to_string_lossy().into_owned(),
                allow_nether: false,
                allow_end: false,
                ..Default::default()
            },
            AdvancedConfiguration::default(),
            TelemetryConfig::default(),
            VanillaData::default(),
            vec![],
        )
        .await?;
        let world = server.worlds.load().first().cloned().ok_or("No world")?;
        let make_player = |name: &str| {
            let (transport, _peer) = tokio::io::duplex(64);
            let (read, write) = tokio::io::split(transport);
            let pending = PendingConnection::from_transport(
                Box::new(read),
                Box::new(write),
                SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
                1,
                PacketRateLimiter::new(false, 0.0, 0.0),
                Arc::downgrade(&server),
            );
            let profile = GameProfile {
                id: uuid::Uuid::from_u128(42),
                name: name.to_string(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            };
            let client =
                JavaClient::from_pending(pending, profile.clone(), PlayerConfig::default());
            Arc::new(Player::new(
                Arc::new(ClientPlatform::Java(client)),
                profile,
                PlayerConfig::default(),
                &world,
                GameMode::Survival,
            ))
        };
        let first = make_player("First");
        let duplicate = make_player("Second");
        let admitted = server.try_admit_player(&world, &first);
        let rejected = server.try_admit_player(&world, &duplicate);
        server.stop();
        server.shutdown().await;
        assert!(admitted.is_ok());
        assert!(matches!(
            rejected,
            Err((crate::net::DisconnectReason::LoggedInOtherLocation, _))
        ));
        assert!(Arc::ptr_eq(
            &server
                .get_player_by_uuid(first.gameprofile.id)
                .ok_or("Lost winner")?,
            &first
        ));
        Ok(())
    }
}
