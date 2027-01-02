//! Skipping individual checks requires the same pairings and full coverage of the group bounds.

use super::{
    Arc, Cylindrical, FxHashSet, GameMode, Player, PlayerViewSnapshot, PoisonError, TrackedEntity,
    Vector2, Viewers, World,
};
use std::num::NonZeroU8;

use super::PlayerRegistry;

impl Viewers {
    pub(super) fn changed(&mut self) {
        self.membership = super::visibility::ViewerMembership::default();
        self.clear_groups();
    }

    pub(super) fn pairing_changed(&mut self, player: &Arc<Player>, paired: bool) {
        self.membership.set(player, paired);
        self.clear_groups();
    }

    fn clear_groups(&mut self) {
        self.audience.take();
        self.shared = crate::net::java::SharedRecipients::default();
        *self
            .covered_players
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    // A reconnect can reuse a UUID, so coverage depends on the exact connections.
    pub(super) fn covers(&self, roster: &Arc<PlayerRegistry>, actor: i32) -> bool {
        if self.len() != roster.len() && self.len() + 1 != roster.len() {
            return false;
        }
        let mut last = self
            .covered_players
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if last.as_ref().is_some_and(|list| Arc::ptr_eq(list, roster)) {
            return true;
        }
        let mut expected = 0;
        for player in roster.iter() {
            if player.entity_id() != actor {
                expected += 1;
                if !self
                    .get(&player.gameprofile.id)
                    .is_some_and(|v| Arc::ptr_eq(&v.player, player))
                {
                    return false;
                }
            }
        }
        if expected != self.len() {
            return false;
        }
        *last = Some(roster.clone());
        true
    }
}

pub(super) type CoveredPlayers = std::sync::Mutex<Option<Arc<PlayerRegistry>>>;

// The first player's viewers may form a smaller group than the world roster. Each entity
// must still match that group before it can skip visibility checks.
pub(super) fn roster(world: &World, entities: &[Arc<TrackedEntity>]) -> Arc<PlayerRegistry> {
    let all = world.players.load_full();
    let min = crate::world::player_search::MIN_PLAYERS_TO_SORT;
    if all.len() <= min || entities.len() < min {
        return all;
    }
    let Some((tracked, actor)) = entities
        .iter()
        .find_map(|e| Some((e, e.entity.get_player()?)))
    else {
        return all;
    };
    let Ok(viewers) = tracked.seen_by.try_read() else {
        return all;
    };
    let count = viewers.len() + 1;
    if count >= all.len() || count < min || viewers.contains_key(&actor.gameprofile.id) {
        return all;
    }
    let mut last = viewers
        .covered_players
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let Some(previous) = last.as_ref()
        && previous.len() == count
    {
        return previous.clone();
    }
    let Some(actor) = all.iter().find(|p| std::ptr::eq(p.as_ref(), actor)) else {
        return all;
    };
    let mut group = Vec::with_capacity(count);
    group.push(actor.clone());
    group.extend(viewers.values().map(|viewer| viewer.player.clone()));
    let group = Arc::new(group);
    *last = Some(group.clone());
    group
}

pub(super) struct ViewBounds<'a> {
    roster: &'a Arc<PlayerRegistry>,
    min: Vector2<f64>,
    max: Vector2<f64>,
    first: Vector2<i32>,
    last: Vector2<i32>,
    distance: i32,
    watched: NonZeroU8,
}

impl<'a> ViewBounds<'a> {
    pub(super) fn new(
        roster: &'a Arc<PlayerRegistry>,
        snapshots: &[PlayerViewSnapshot<'_>],
    ) -> Option<Self> {
        if snapshots.len() < crate::world::player_search::MIN_PLAYERS_TO_SORT
            || snapshots.len() != roster.len()
        {
            return None;
        }
        // Regional batches can visit the same roster in a different order.
        if !same_players(roster, snapshots.iter().map(|s| s.player)) {
            return None;
        }
        let s = snapshots[0];
        let mut bounds = Self {
            roster,
            min: Vector2::new(s.pos.x, s.pos.z),
            max: Vector2::new(s.pos.x, s.pos.z),
            first: s.watched.center,
            last: s.watched.center,
            distance: s.view_distance,
            watched: s.watched.view_distance,
        };
        for s in snapshots {
            if !s.pos.x.is_finite() || !s.pos.z.is_finite() {
                return None;
            }
            bounds.min.x = bounds.min.x.min(s.pos.x);
            bounds.min.y = bounds.min.y.min(s.pos.z);
            bounds.max.x = bounds.max.x.max(s.pos.x);
            bounds.max.y = bounds.max.y.max(s.pos.z);
            bounds.first.x = bounds.first.x.min(s.watched.center.x);
            bounds.first.y = bounds.first.y.min(s.watched.center.y);
            bounds.last.x = bounds.last.x.max(s.watched.center.x);
            bounds.last.y = bounds.last.y.max(s.watched.center.y);
            bounds.distance = bounds.distance.min(s.view_distance);
            bounds.watched = bounds.watched.min(s.watched.view_distance);
        }
        Some(bounds)
    }

    pub(super) fn includes(&self, tracked: &TrackedEntity) -> bool {
        let entity = tracked.entity.get_entity();
        let pos = entity.pos.load();
        let dx = (self.min.x - pos.x).abs().max((self.max.x - pos.x).abs());
        let dz = (self.min.y - pos.z).abs().max((self.max.y - pos.z).abs());
        let radius = f64::from(self.distance.min(tracked.tracking_range as i32) * 16);
        if !dx.is_finite() || !dz.is_finite() || dx.mul_add(dx, dz * dz) > radius * radius {
            return false;
        }
        let chunk = entity.chunk_pos.load();
        for x in [self.first.x, self.last.x] {
            for z in [self.first.y, self.last.y] {
                let corner = Cylindrical::new(Vector2::new(x, z), self.watched);
                if !corner.is_within_distance(chunk.x, chunk.y) {
                    return false;
                }
            }
        }
        tracked
            .entity
            .get_player()
            .is_none_or(|p| p.gamemode.load() != GameMode::Spectator)
            && tracked
                .seen_by
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .covers(self.roster, tracked.entity_id)
    }
}

fn same_players<'a>(
    roster: &[Arc<Player>],
    players: impl ExactSizeIterator<Item = &'a Arc<Player>> + Clone,
) -> bool {
    if roster.len() != players.len() {
        return false;
    }
    if roster
        .iter()
        .zip(players.clone())
        .all(|(left, right)| Arc::ptr_eq(left, right))
    {
        return true;
    }
    let mut current: FxHashSet<_> = roster.iter().map(Arc::as_ptr).collect();
    players
        .into_iter()
        .all(|player| current.remove(&Arc::as_ptr(player)))
}
