//! Each bit identifies a connection. The viewer lock keeps the mask and viewer map in sync.

use super::{
    Arc, Cylindrical, FxHashMap, FxHashSet, GameMode, Mutex, Player, PlayerViewSnapshot,
    PoisonError, TrackedEntity, TrackingBatch, Uuid, Vector2, Vector3, Viewers, World,
    coverage::ViewBounds,
};
use crate::world::player_search::MIN_PLAYERS_TO_SORT;
use std::sync::{OnceLock, Weak};

use super::PlayerRegistry;
const WIDTH: usize = u64::BITS as usize;

const fn bit(slot: usize) -> u64 {
    1 << (slot % WIDTH)
}

fn indices(word: usize, mut bits: u64) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        if bits == 0 {
            return None;
        }
        let slot = word * WIDTH + bits.trailing_zeros() as usize;
        bits &= bits - 1;
        Some(slot)
    })
}

struct ViewerIndex {
    // The weak reference prevents a new roster from reusing this address.
    generation: Weak<PlayerRegistry>,
    slots: FxHashMap<usize, usize>,
}

impl ViewerIndex {
    fn slot(&self, player: &Arc<Player>) -> Option<usize> {
        self.slots.get(&Arc::as_ptr(player).addr()).copied()
    }
}

pub(super) struct ViewerSlots {
    players: Arc<PlayerRegistry>,
    index: OnceLock<Arc<ViewerIndex>>,
}

impl ViewerSlots {
    pub(super) fn new(world: &World) -> Self {
        Self {
            players: world.players.load_full(),
            index: OnceLock::new(),
        }
    }

    fn index(&self) -> &Arc<ViewerIndex> {
        self.index.get_or_init(|| {
            Arc::new(ViewerIndex {
                generation: Arc::downgrade(&self.players),
                slots: self
                    .players
                    .iter()
                    .enumerate()
                    .map(|(slot, player)| (Arc::as_ptr(player).addr(), slot))
                    .collect(),
            })
        })
    }

    fn words(&self) -> usize {
        self.players.len().div_ceil(WIDTH)
    }

    fn dense(&self, count: usize) -> bool {
        count >= MIN_PLAYERS_TO_SORT && count >= self.words()
    }
}

struct ViewerMask {
    index: Arc<ViewerIndex>,
    words: Vec<u64>,
}

#[derive(Default)]
pub(super) struct ViewerMembership(Mutex<Option<ViewerMask>>);

impl ViewerMembership {
    pub(super) fn set(&mut self, player: &Arc<Player>, paired: bool) {
        let cached = self.0.get_mut().unwrap_or_else(PoisonError::into_inner);
        let Some(mask) = cached else { return };
        let Some(slot) = mask
            .index
            .slot(player)
            .filter(|_| mask.index.generation.strong_count() != 0)
        else {
            *cached = None;
            return;
        };
        if paired {
            mask.words[slot / WIDTH] |= bit(slot);
        } else {
            mask.words[slot / WIDTH] &= !bit(slot);
        }
    }
}

impl Viewers {
    fn with_mask<T>(&self, slots: &ViewerSlots, read: impl FnOnce(&[u64]) -> T) -> Option<T> {
        let mut cache = self
            .membership
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(mask) = &*cache
            && std::ptr::eq(mask.index.generation.as_ptr(), Arc::as_ptr(&slots.players))
        {
            slots.index.get_or_init(|| mask.index.clone());
            return Some(read(&mask.words));
        }
        let index = slots.index();
        let mut words = vec![0; slots.words()];
        for viewer in self.values() {
            let slot = index.slot(&viewer.player)?;
            words[slot / WIDTH] |= bit(slot);
        }
        let result = read(&words);
        // Avoid retaining a world-sized mask for a few nearby viewers.
        *cache = slots.dense(self.len()).then(|| ViewerMask {
            index: index.clone(),
            words,
        });
        Some(result)
    }
}

impl TrackingBatch {
    pub(super) fn for_each_viewer(
        world: &World,
        entities: &[Arc<TrackedEntity>],
        mut visit: impl FnMut(&Arc<Player>),
    ) {
        if entities.is_empty() {
            return;
        }
        if let [tracked] = entities {
            let viewers = tracked
                .seen_by
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            for viewer in viewers.values() {
                visit(&viewer.player);
            }
            return;
        }
        let slots = ViewerSlots::new(world);
        let mut union = Vec::new();
        let mut visited = FxHashSet::default();
        for tracked in entities {
            let viewers = tracked
                .seen_by
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            if slots.dense(viewers.len())
                && viewers
                    .with_mask(&slots, |words| {
                        union.resize(words.len(), 0);
                        for (seen, &word) in union.iter_mut().zip(words) {
                            *seen |= word;
                        }
                    })
                    .is_some()
            {
                continue;
            }
            // A departed viewer can still own a route until its removal packet is sent.
            for viewer in viewers.values() {
                if visited.insert(Arc::as_ptr(&viewer.player)) {
                    visit(&viewer.player);
                }
            }
        }
        for (word, bits) in union.into_iter().enumerate() {
            for slot in indices(word, bits) {
                let player = &slots.players[slot];
                if !visited.contains(&Arc::as_ptr(player)) {
                    visit(player);
                }
            }
        }
    }
}

struct ViewCell {
    watched: Cylindrical,
    distance: i32,
    min: Vector2<f64>,
    max: Vector2<f64>,
    members: Vec<(usize, u64)>,
}

struct ViewLayout {
    // Only slots in the selection have a valid snapshot index.
    order: Vec<usize>,
    selected: Vec<u64>,
    empty: Vec<u64>,
    cells: Vec<ViewCell>,
}

impl ViewLayout {
    fn new(slots: &ViewerSlots, snapshots: &[PlayerViewSnapshot<'_>]) -> Option<Self> {
        let mut order = vec![usize::MAX; slots.players.len()];
        for (i, snap) in snapshots.iter().enumerate() {
            let slot = slots.index().slot(snap.player)?;
            if order[slot] != usize::MAX || !snap.pos.x.is_finite() || !snap.pos.z.is_finite() {
                return None;
            }
            order[slot] = i;
        }
        let mut selected = vec![0; slots.words()];
        let mut cells = FxHashMap::default();
        for (slot, &i) in order.iter().enumerate() {
            let Some(s) = snapshots.get(i) else { continue };
            let key = (s.watched.center, s.watched.view_distance, s.view_distance);
            let cell = cells.entry(key).or_insert_with(|| ViewCell {
                watched: s.watched,
                distance: s.view_distance,
                min: Vector2::new(s.pos.x, s.pos.z),
                max: Vector2::new(s.pos.x, s.pos.z),
                members: Vec::new(),
            });
            cell.min.x = cell.min.x.min(s.pos.x);
            cell.min.y = cell.min.y.min(s.pos.z);
            cell.max.x = cell.max.x.max(s.pos.x);
            cell.max.y = cell.max.y.max(s.pos.z);
            let word = slot / WIDTH;
            selected[word] |= bit(slot);
            if let Some((prev, bits)) = cell.members.last_mut()
                && *prev == word
            {
                *bits |= bit(slot);
            } else {
                cell.members.push((word, bit(slot)));
            }
        }
        Some(Self {
            order,
            empty: vec![0; selected.len()],
            selected,
            cells: cells.into_values().collect(),
        })
    }
}

struct WatchedRegions {
    viewers: FxHashMap<[i32; 2], Vec<usize>>,
    by_uuid: FxHashMap<Uuid, usize>,
}

impl WatchedRegions {
    const fn region(chunk: Vector2<i32>) -> [i32; 2] {
        [chunk.x >> 4, chunk.y >> 4]
    }

    fn new(snapshots: &[PlayerViewSnapshot<'_>]) -> Self {
        let mut viewers = FxHashMap::default();
        let mut by_uuid =
            FxHashMap::with_capacity_and_hasher(snapshots.len(), rustc_hash::FxBuildHasher);
        for (slot, snap) in snapshots.iter().enumerate() {
            by_uuid.insert(snap.player.gameprofile.id, slot);
            let (min, max) = snap.watched.chunk_bounds();
            let [x0, z0] = Self::region(min);
            let [x1, z1] = Self::region(max);
            for x in x0..=x1 {
                for z in z0..=z1 {
                    viewers.entry([x, z]).or_insert_with(Vec::new).push(slot);
                }
            }
        }
        Self { viewers, by_uuid }
    }
}

pub(super) struct PlayerViews<'a> {
    slots: &'a ViewerSlots,
    snapshots: &'a [PlayerViewSnapshot<'a>],
    bounds: Option<&'a ViewBounds<'a>>,
    layout: OnceLock<Option<ViewLayout>>,
    regions: OnceLock<WatchedRegions>,
}

impl<'a> PlayerViews<'a> {
    pub(super) const fn new(
        slots: &'a ViewerSlots,
        snapshots: &'a [PlayerViewSnapshot<'a>],
        bounds: Option<&'a ViewBounds<'a>>,
    ) -> Self {
        Self {
            slots,
            snapshots,
            bounds,
            layout: OnceLock::new(),
            regions: OnceLock::new(),
        }
    }

    pub(super) fn update(&self, tracked: &TrackedEntity, chunk_changed: bool) {
        if !chunk_changed && self.bounds.is_some_and(|bounds| bounds.includes(tracked)) {
            return;
        }
        let chunk = tracked.entity.get_entity().chunk_pos.load();
        if self.snapshots.len() > 8 && self.update_sparse(tracked, chunk, chunk_changed) {
            return;
        }
        // Crossing a chunk boundary requires a new delivery check for every visible viewer.
        let changes = if chunk_changed {
            None
        } else {
            self.changes(tracked)
        };
        tracked.update_viewers(
            chunk,
            self.snapshots.iter().copied(),
            chunk_changed,
            changes,
        );
    }

    fn update_sparse(
        &self,
        tracked: &TrackedEntity,
        chunk: Vector2<i32>,
        chunk_changed: bool,
    ) -> bool {
        const INLINE_WORDS: usize = 16;
        let regions = self
            .regions
            .get_or_init(|| WatchedRegions::new(self.snapshots));
        let nearby = regions
            .viewers
            .get(&WatchedRegions::region(chunk))
            .map_or(&[][..], Vec::as_slice);
        if nearby.len() > self.snapshots.len() / 2 {
            return false;
        }
        let viewers = tracked
            .seen_by
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        if viewers.len() > self.snapshots.len() / 2 {
            return false;
        }
        if viewers.is_empty() && nearby.is_empty() {
            return true;
        }

        // Former viewers outside the search area still need removals. The mask visits each
        // current or former viewer once, in snapshot order.
        let len = self.snapshots.len().div_ceil(WIDTH);
        let mut inline = [0; INLINE_WORDS];
        let mut spilled;
        let selected = if len <= INLINE_WORDS {
            &mut inline[..len]
        } else {
            spilled = vec![0; len];
            &mut spilled[..]
        };
        for &slot in viewers
            .keys()
            .filter_map(|id| regions.by_uuid.get(id))
            .chain(nearby)
        {
            selected[slot / WIDTH] |= bit(slot);
        }
        drop(viewers);
        let players = selected
            .iter()
            .enumerate()
            .flat_map(|(word, &bits)| indices(word, bits))
            .map(|slot| self.snapshots[slot]);
        tracked.update_viewers(chunk, players, chunk_changed, None);
        true
    }

    fn changes(&self, tracked: &TrackedEntity) -> Option<VisibilityChanges<'_>> {
        let entity = tracked.entity.get_entity();
        let pos = entity.pos.load();
        if !self.slots.dense(self.snapshots.len())
            || !pos.x.is_finite()
            || !pos.z.is_finite()
            || tracked
                .entity
                .get_player()
                .is_some_and(|p| p.gamemode.load() == GameMode::Spectator)
        {
            return None;
        }
        let layout = self
            .layout
            .get_or_init(|| ViewLayout::new(self.slots, self.snapshots))
            .as_ref()?;
        let chunk = entity.chunk_pos.load();
        let range = tracked.get_effective_range();
        let mut visible = vec![0; layout.selected.len()];
        for cell in &layout.cells {
            if !cell.watched.is_within_distance(chunk.x, chunk.y) {
                continue;
            }
            let radius = f64::from(cell.distance.min(range as i32) * 16);
            let dx = (cell.min.x - pos.x).max(pos.x - cell.max.x).max(0.0);
            let dz = (cell.min.y - pos.z).max(pos.z - cell.max.y).max(0.0);
            if dx.mul_add(dx, dz * dz) > radius * radius {
                continue;
            }
            let dx = (cell.min.x - pos.x).abs().max((cell.max.x - pos.x).abs());
            let dz = (cell.min.y - pos.z).abs().max((cell.max.y - pos.z).abs());
            let inside = dx.mul_add(dx, dz * dz) <= radius * radius;
            for &(word, bits) in &cell.members {
                if inside {
                    visible[word] |= bits;
                } else {
                    for slot in indices(word, bits) {
                        if self.snapshots[layout.order[slot]].in_range(pos, range, None) {
                            visible[word] |= bit(slot);
                        }
                    }
                }
            }
        }
        Some(VisibilityChanges {
            state: (pos, range),
            chunk,
            actor: tracked.entity_id,
            layout,
            slots: self.slots,
            snapshots: self.snapshots,
            visible,
            cursor: 0,
            budget: self.snapshots.len(),
        })
    }
}

pub(super) struct VisibilityChanges<'a> {
    pub(super) state: (Vector3<f64>, u32),
    pub(super) chunk: Vector2<i32>,
    actor: i32,
    layout: &'a ViewLayout,
    slots: &'a ViewerSlots,
    snapshots: &'a [PlayerViewSnapshot<'a>],
    visible: Vec<u64>,
    cursor: usize,
    budget: usize,
}

impl VisibilityChanges<'_> {
    // Callbacks can change later pairings. Fall back to a full scan when repeated
    // searches of the live mask get too expensive.
    pub(super) fn skip(&mut self, viewers: &Viewers, target: Option<&Player>) -> Option<usize> {
        if self.budget == 0 || target.is_some_and(|p| p.gamemode.load() == GameMode::Spectator) {
            self.budget = 0;
            return Some(0);
        }
        let mut search = |paired: &[u64]| {
            let mut first = self.snapshots.len();
            for (word, &current) in paired.iter().enumerate() {
                let changed = (self.visible[word] ^ current) & self.layout.selected[word];
                self.budget = self
                    .budget
                    .saturating_sub(1 + changed.count_ones() as usize);
                if self.budget == 0 {
                    return self.cursor;
                }
                for slot in indices(word, changed) {
                    let i = self.layout.order[slot];
                    if i >= self.cursor && i < first && self.snapshots[i].entity_id != self.actor {
                        first = i;
                    }
                }
            }
            first
        };
        let next = if viewers.is_empty() {
            Some(search(&self.layout.empty))
        } else {
            viewers.with_mask(self.slots, search)
        };
        let Some(next) = next else {
            self.budget = 0;
            return Some(0);
        };
        if next == self.snapshots.len() {
            return None;
        }
        let skip = next - self.cursor;
        self.cursor = next + 1;
        Some(skip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityBase, ai::test_support};
    use pumpkin_data::dimension::Dimension;
    use std::num::NonZeroU8;

    #[tokio::test]
    async fn partial_views_preserve_order_and_recheck_pairings_across_words()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut peers = Vec::new();
        let chunk = Vector2::new(0, 0);
        let distance = NonZeroU8::new(3).unwrap();
        for i in 0..68 {
            let (p, peer) = test_support::java_sound_recipient(&server, &world, &format!("P{i}"))?;
            let x = match i {
                62 => 96.0,
                64 => 48.0f64.next_up(),
                65 => 48.0,
                67 => 200.0,
                _ => 0.0,
            };
            p.get_entity().set_pos(Vector3::new(x, 64., 0.));
            let center = match i {
                62 => Vector2::new(4, 0),
                64 | 65 => Vector2::new(3, 0),
                66 => Vector2::new(5, 0),
                _ => chunk,
            };
            p.watched_section.store(Cylindrical::new(center, distance));
            if i != 5 {
                p.chunk_sender.lock().unwrap().mark_sent_out_of_band(chunk);
            }
            peers.push(peer);
        }
        let slots = ViewerSlots::new(&world);
        let players = &slots.players;
        let actor = TrackedEntity::new(players[0].clone(), 3, 1, false);
        for (i, player) in players.iter().enumerate() {
            if !matches!(i, 0 | 3 | 5) {
                actor
                    .insert_viewer(player)
                    .ok_or("Missing initial pairing")?;
            }
        }
        let mut snapshots: Vec<_> = players[..67]
            .iter()
            .rev()
            .map(PlayerViewSnapshot::new)
            .collect();
        for snap in &mut snapshots {
            snap.view_distance = 3;
        }
        let views = PlayerViews::new(&slots, &snapshots, None);
        let mut changes = views.changes(&actor).ok_or("Expected a partial view")?;
        let next = |changes: &mut VisibilityChanges<'_>| {
            changes.skip(&actor.seen_by.read().unwrap(), actor.entity.get_player())
        };
        assert_eq!(next(&mut changes), Some(0));
        // The first removal callback can invalidate another pairing.
        actor.forget_player(&players[65]);
        assert_eq!(next(&mut changes), Some(0));
        views.update(&actor, false);
        for (i, player) in players.iter().enumerate() {
            assert_eq!(
                actor.is_seen_by(&player.gameprofile.id),
                !matches!(i, 0 | 5 | 62 | 64 | 66),
                "slot {i}"
            );
        }
        players[5]
            .chunk_sender
            .lock()
            .unwrap()
            .mark_sent_out_of_band(chunk);
        views.update(&actor, false);
        assert!(actor.is_seen_by(&players[5].gameprofile.id));
        assert_eq!(
            next(&mut views.changes(&actor).ok_or("Missing index")?),
            None
        );
        drop(peers);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn sparse_views_find_the_first_changed_pairing_without_caching_the_roster()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut peers = Vec::new();
        let distance = NonZeroU8::new(3).unwrap();
        let origin = Vector2::new(0, 0);
        for i in 0..WIDTH + 2 {
            let (p, peer) = test_support::java_sound_recipient(&server, &world, &format!("V{i}"))?;
            let center = if i == 0 || i == WIDTH {
                origin
            } else {
                Vector2::new(32, 0)
            };
            p.get_entity()
                .set_pos(Vector3::new(f64::from(center.x * 16), 64., 0.));
            p.watched_section.store(Cylindrical::new(center, distance));
            p.chunk_sender.lock().unwrap().mark_sent_out_of_band(origin);
            peers.push(peer);
        }
        let slots = ViewerSlots::new(&world);
        let actor = TrackedEntity::new(slots.players[0].clone(), 3, 1, false);
        let snapshots: Vec<_> = slots.players.iter().map(PlayerViewSnapshot::new).collect();
        let views = PlayerViews::new(&slots, &snapshots, None);
        let next = || -> Result<_, &'static str> {
            let mut changed = views
                .changes(&actor)
                .ok_or("no view for a sparse audience")?;
            let viewers = actor.seen_by.read().unwrap();
            let change = changed.skip(&viewers, actor.entity.get_player());
            assert!(viewers.membership.0.lock().unwrap().is_none());
            Ok(change)
        };
        assert_eq!(next()?, Some(WIDTH));
        actor
            .insert_viewer(&slots.players[WIDTH])
            .ok_or("missing pairing")?;
        assert_eq!(next()?, None);
        actor
            .insert_viewer(&slots.players[WIDTH + 1])
            .ok_or("missing distant pairing")?;
        assert_eq!(next()?, Some(WIDTH + 1));
        views.update(&actor, false);
        assert!(actor.is_seen_by(&slots.players[WIDTH].gameprofile.id));
        assert!(!actor.is_seen_by(&slots.players[WIDTH + 1].gameprofile.id));
        actor.forget_player(&slots.players[WIDTH]);
        views.update(&actor, false);
        assert!(actor.is_seen_by(&slots.players[WIDTH].gameprofile.id));
        drop(peers);
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn viewer_union_keeps_only_actual_pairings_after_a_connection_change()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let mut peers = Vec::new();
        for i in 0..MIN_PLAYERS_TO_SORT + 4 {
            let (_, peer) = test_support::java_sound_recipient(&server, &world, &format!("U{i}"))?;
            peers.push(peer);
        }
        let roster = world.players.load_full();
        let actors = [0, 1].map(|i| Arc::new(TrackedEntity::new(roster[i].clone(), 3, 1, false)));
        for (i, actor) in actors.iter().enumerate() {
            for (j, viewer) in roster.iter().enumerate() {
                if j != i && j != 2 && j != i + 3 {
                    actor.insert_viewer(viewer).ok_or("Missing pairing")?;
                }
            }
        }
        let union = || {
            let mut members = FxHashSet::default();
            TrackingBatch::for_each_viewer(&world, &actors, |p| {
                assert!(members.insert(p.entity_id()), "visited a viewer twice");
            });
            members
        };
        let mut expected: FxHashSet<_> = roster.iter().map(|p| p.entity_id()).collect();
        expected.remove(&roster[2].entity_id());
        assert_eq!(union(), expected);
        assert!(world.take_player_out_for_credits(&roster[2]));
        assert_eq!(union(), expected);
        let old = &roster[4];
        let replacement = Arc::new(Player::new(
            old.client.clone(),
            old.gameprofile.clone(),
            old.config.load_full().as_ref().clone(),
            &world,
            GameMode::Survival,
        ));
        actors[0].forget_player(old);
        actors[0]
            .insert_viewer(&replacement)
            .ok_or("Missing replacement")?;
        expected.remove(&old.entity_id());
        expected.insert(replacement.entity_id());
        assert_eq!(union(), expected);
        assert_eq!(TrackingBatch::viewer_ids(&world, &actors), expected);
        drop(peers);
        server.shutdown().await;
        Ok(())
    }
}
