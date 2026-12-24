use crate::{HostContext, HostResult};
use pumpkin_core::{
    server::Server,
    world::bossbar::{Bossbar, BossbarColor, BossbarDivisions, BossbarFlags},
};
use pumpkin_macros::api;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use uuid::Uuid;

pub const API_SINCE: &str = "0.1.0";

#[api(import = "player")]
pub type Player = Arc<pumpkin_core::entity::player::Player>;
#[api(import = "text")]
pub type TextComponent = pumpkin_util::text::TextComponent;

/// Represents the color of a boss bar.
#[api(mirror = "BossbarColor")]
#[derive(Clone, Copy)]
pub enum BossBarColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    White,
}

/// Represents the notches/divisions of a boss bar.
#[api]
#[derive(Clone, Copy)]
#[expect(
    non_camel_case_types,
    reason = "Keep the numeric segment separate in the released WIT case names"
)]
pub enum BossBarDivision {
    NoDivision,
    Notches_6,
    Notches_10,
    Notches_12,
    Notches_20,
}

/// Metadata flags that can be toggled on a boss bar.
#[api]
#[derive(Clone, Copy)]
pub struct BossBarMetadata {
    /// Darkens the sky for players who see the boss bar.
    pub darken_sky: bool,
    /// If true, the bar is considered a "dragon bar" (used for Ender Dragon).
    pub dragon_bar: bool,
    /// If true, fog is created around the players who see the boss bar.
    pub create_fog: bool,
}

struct PluginBossBar {
    bossbar: Bossbar,
    players: Vec<Uuid>,
    server: Weak<Server>,
}

/// Thread-safe handle for a plugin boss bar.
///
/// `send_lock` serializes mutating updates and their outbound packet sends so clients observe
/// changes in state-mutation order, while `state` is never held across packet sends so packet
/// observers reading boss bar getters cannot deadlock.
pub struct PluginBossBarHandle {
    state: tokio::sync::Mutex<PluginBossBar>,
    send_lock: Mutex<()>,
}

impl PluginBossBarHandle {
    fn lock_send(&self) -> MutexGuard<'_, ()> {
        self.send_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for PluginBossBarHandle {
    fn drop(&mut self) {
        let pbb = self.state.get_mut();
        let uuid = pbb.bossbar.uuid;
        let players = std::mem::take(&mut pbb.players);
        remove_from_players(uuid, players, pbb.server.upgrade());
    }
}

#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct BossBar(pub Arc<PluginBossBarHandle>);

#[api(resource, mapped)]
impl BossBar {
    /// Creates a new boss bar.
    #[api(constructor)]
    pub fn new(
        ctx: &HostContext<'_>,
        title: TextComponent,
        color: BossBarColor,
        division: BossBarDivision,
    ) -> HostResult<Self> {
        let mut bossbar = Bossbar::new(title);
        bossbar.color = color.into();
        bossbar.division = BossbarDivisions::from(division);

        let server = ctx.require_server()?;
        Ok(Self(Arc::new(PluginBossBarHandle {
            state: tokio::sync::Mutex::new(PluginBossBar {
                bossbar,
                players: Vec::new(),
                server: Arc::downgrade(server),
            }),
            send_lock: Mutex::new(()),
        })))
    }

    fn update<T>(&self, mutate: impl FnOnce(&mut Bossbar) -> T, send: impl Fn(&Player, &Uuid, &T)) {
        let _send_guard = self.0.lock_send();
        let (uuid, players, server, value) = {
            let mut pbb = self.0.state.blocking_lock();
            let value = mutate(&mut pbb.bossbar);
            (
                pbb.bossbar.uuid,
                pbb.players.clone(),
                pbb.server.upgrade(),
                value,
            )
        };
        if let Some(server) = server {
            for player_uuid in players {
                if let Some(player) = server.get_player_by_uuid(player_uuid) {
                    send(&player, &uuid, &value);
                }
            }
        }
    }

    /// Returns the title of this boss bar.
    pub async fn get_title(&self) -> TextComponent {
        self.0.state.lock().await.bossbar.title.clone()
    }

    /// Sets the title of this boss bar.
    #[api(blocking)]
    pub fn set_title(&self, title: TextComponent) {
        self.update(
            |bossbar| {
                bossbar.title = title.clone();
                title
            },
            |player, uuid, title| player.update_bossbar_title(uuid, title.clone()),
        );
    }

    /// Returns the health (0.0 to 1.0) of this boss bar.
    pub async fn get_health(&self) -> f32 {
        self.0.state.lock().await.bossbar.health
    }

    /// Sets the health (0.0 to 1.0) of this boss bar.
    #[api(blocking)]
    pub fn set_health(&self, health: f32) {
        self.update(
            |bossbar| bossbar.health = health,
            |player, uuid, ()| player.update_bossbar_health(uuid, health),
        );
    }

    /// Returns the color of this boss bar.
    pub async fn get_color(&self) -> BossBarColor {
        self.0.state.lock().await.bossbar.color.into()
    }

    /// Sets the color of this boss bar.
    #[api(blocking)]
    pub fn set_color(&self, color: BossBarColor) {
        let color: BossbarColor = color.into();
        self.update(
            |bossbar| {
                bossbar.color = color;
                bossbar.division
            },
            |player, uuid, division| player.update_bossbar_style(uuid, color, *division),
        );
    }

    /// Returns the division of this boss bar.
    pub async fn get_division(&self) -> BossBarDivision {
        BossBarDivision::from(self.0.state.lock().await.bossbar.division)
    }

    /// Sets the division of this boss bar.
    #[api(blocking)]
    pub fn set_division(&self, division: BossBarDivision) {
        let division = BossbarDivisions::from(division);
        self.update(
            |bossbar| {
                bossbar.division = division;
                bossbar.color
            },
            |player, uuid, color| player.update_bossbar_style(uuid, *color, division),
        );
    }

    /// Returns the currently active metadata on this boss bar.
    pub async fn get_metadata(&self) -> BossBarMetadata {
        BossBarMetadata::from(self.0.state.lock().await.bossbar.flags)
    }

    /// Updates the metadata on this boss bar.
    #[api(blocking)]
    pub fn set_metadata(&self, metadata: BossBarMetadata) {
        let flags = BossbarFlags::from(metadata);
        self.update(
            |bossbar| bossbar.flags = flags,
            |player, uuid, ()| player.update_bossbar_flags(uuid, flags),
        );
    }

    /// Adds a player to this boss bar, making it visible to them.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned player handle"
    )]
    pub fn add_player(&self, player: Player) {
        let _send_guard = self.0.lock_send();
        let bossbar = {
            let mut pbb = self.0.state.blocking_lock();
            let uuid = player.gameprofile.id;
            if pbb.players.contains(&uuid) {
                None
            } else {
                pbb.players.push(uuid);
                Some(pbb.bossbar.clone())
            }
        };
        if let Some(bossbar) = bossbar {
            player.send_bossbar(&bossbar);
        }
    }

    /// Removes a player from this boss bar, hiding it from them.
    #[api(blocking)]
    #[expect(
        clippy::needless_pass_by_value,
        reason = "The v0.2 WIT signature takes an owned player handle"
    )]
    pub fn remove_player(&self, player: Player) {
        let _send_guard = self.0.lock_send();
        let bossbar_uuid = {
            let mut pbb = self.0.state.blocking_lock();
            let uuid = player.gameprofile.id;
            pbb.players.iter().position(|&x| x == uuid).map(|idx| {
                pbb.players.remove(idx);
                pbb.bossbar.uuid
            })
        };
        if let Some(bossbar_uuid) = bossbar_uuid {
            player.remove_bossbar(bossbar_uuid);
        }
    }

    /// Returns a list of all players currently seeing this boss bar.
    pub async fn get_players(&self, ctx: &HostContext<'_>) -> HostResult<Vec<Player>> {
        let players = self.0.state.lock().await.players.clone();
        let server = ctx.require_server()?;
        Ok(players
            .into_iter()
            .filter_map(|uuid| server.get_player_by_uuid(uuid))
            .collect())
    }

    /// Removes this boss bar from all players and cleans it up.
    #[api(blocking)]
    pub fn remove_all(&self) {
        let _send_guard = self.0.lock_send();
        let (uuid, players, server) = {
            let mut pbb = self.0.state.blocking_lock();
            (
                pbb.bossbar.uuid,
                std::mem::take(&mut pbb.players),
                pbb.server.upgrade(),
            )
        };
        remove_from_players(uuid, players, server);
    }
}

fn remove_from_players(uuid: Uuid, players: Vec<Uuid>, server: Option<Arc<Server>>) {
    if let Some(server) = server {
        for player_uuid in players {
            if let Some(player) = server.get_player_by_uuid(player_uuid) {
                player.remove_bossbar(uuid);
            }
        }
    }
}

impl From<BossbarDivisions> for BossBarDivision {
    fn from(division: BossbarDivisions) -> Self {
        match division {
            BossbarDivisions::NoDivision => Self::NoDivision,
            BossbarDivisions::Notches6 => Self::Notches_6,
            BossbarDivisions::Notches10 => Self::Notches_10,
            BossbarDivisions::Notches12 => Self::Notches_12,
            BossbarDivisions::Notches20 => Self::Notches_20,
        }
    }
}

impl From<BossBarDivision> for BossbarDivisions {
    fn from(division: BossBarDivision) -> Self {
        match division {
            BossBarDivision::NoDivision => Self::NoDivision,
            BossBarDivision::Notches_6 => Self::Notches6,
            BossBarDivision::Notches_10 => Self::Notches10,
            BossBarDivision::Notches_12 => Self::Notches12,
            BossBarDivision::Notches_20 => Self::Notches20,
        }
    }
}

impl From<BossbarFlags> for BossBarMetadata {
    fn from(flags: BossbarFlags) -> Self {
        Self {
            darken_sky: flags.contains(BossbarFlags::DARKEN_SKY),
            dragon_bar: flags.contains(BossbarFlags::DRAGON_BAR),
            create_fog: flags.contains(BossbarFlags::CREATE_FOG),
        }
    }
}

impl From<BossBarMetadata> for BossbarFlags {
    fn from(metadata: BossBarMetadata) -> Self {
        let mut f = Self::empty();
        if metadata.darken_sky {
            f |= Self::DARKEN_SKY;
        }
        if metadata.dragon_bar {
            f |= Self::DRAGON_BAR;
        }
        if metadata.create_fog {
            f |= Self::CREATE_FOG;
        }
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boss_bar_conversions_preserve_notches_and_independent_flags() {
        let division = BossBarDivision::from(BossbarDivisions::Notches12);
        assert!(matches!(division, BossBarDivision::Notches_12));
        assert!(BossbarDivisions::from(division) == BossbarDivisions::Notches12);

        let flags = BossbarFlags::DARKEN_SKY | BossbarFlags::CREATE_FOG;
        let metadata = BossBarMetadata::from(flags);
        assert!(metadata.darken_sky && !metadata.dragon_bar && metadata.create_fog);
        assert_eq!(BossbarFlags::from(metadata), flags);
    }
}
