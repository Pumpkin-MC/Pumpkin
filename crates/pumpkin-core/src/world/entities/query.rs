//! Entity and player lookups on `World` (vanilla `EntityGetter`).

use crate::entity::{EntityBase, player::Player};
use crate::world::World;
use crate::world::entities::entity_islands;
use pumpkin_data::entity::EntityType;
use pumpkin_util::math::{boundingbox::BoundingBox, position::BlockPos, vector3::Vector3};
use rand::{rng, seq::IndexedRandom};
use std::collections::HashMap;
use std::sync::Arc;

impl World {
    /// Gets a `Player` by an entity id
    pub fn get_player_by_id(&self, id: i32) -> Option<Arc<Player>> {
        self.entity_index
            .player_by_id(&self.players.load_full(), id)
            .inspect(|_| entity_islands::check_reached(id))
    }

    pub(crate) fn get_entity_or_part(&self, id: i32) -> Option<Arc<dyn EntityBase>> {
        self.get_entity_by_id(id)
            .or_else(|| self.entity_index.part_by_id(&self.entities, id))
    }

    /// Gets an entity by an entity id
    pub fn get_entity_by_id(&self, id: i32) -> Option<Arc<dyn EntityBase>> {
        if let Some(entity) = self.entity_index.by_id(&self.entities, id) {
            entity_islands::check_reached(id);
            return Some(entity);
        }
        if let Some(player) = self
            .entity_index
            .player_by_id(&self.players.load_full(), id)
        {
            entity_islands::check_reached(id);
            return Some(player as Arc<dyn EntityBase>);
        }
        None
    }

    /// Gets a `Player` by a username
    pub fn get_player_by_name(&self, name: &str) -> Option<Arc<Player>> {
        for player in self.players.load().iter() {
            if player.gameprofile.name.eq_ignore_ascii_case(name) {
                return Some(player.clone());
            }
        }
        None
    }

    // Gets all entities at a Box
    pub fn get_all_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query(&self.entities, *aabb)
            .chain(
                self.entity_index
                    .query_players(&self.players.load(), *aabb)
                    .map(|p| p as Arc<dyn EntityBase>),
            )
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    /// Collects collidable entity bounding boxes overlapping `aabb` for movement collision.
    pub(crate) fn collect_entity_collisions(
        &self,
        aabb: &BoundingBox,
        caller: &dyn EntityBase,
        out: &mut Vec<BoundingBox>,
    ) {
        let players = self.players.load();
        self.entity_index
            .collect_collidable_boxes(&self.entities, &players, aabb, caller, out);
    }

    /// Cached 3D box query for explosions; returns `(entities, players)` in registry order.
    /// Callers filter `is_removed()` and `aabb` membership once before iterating.
    pub(crate) fn get_all_for_explosion(
        &self,
        aabb: &BoundingBox,
    ) -> crate::world::entities::ExplosionQueryResult {
        let players = self.players.load();
        self.entity_index
            .query_explosion_box(&self.entities, &players, *aabb)
    }

    // Gets all non Player entities at a Box
    pub fn get_entities_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query(&self.entities, *aabb)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    /// Non-player entities at a box whose type passes `matches`, in list order.
    pub fn get_entities_of_type_at_box(
        &self,
        aabb: &BoundingBox,
        matches: impl Fn(&'static EntityType) -> bool,
    ) -> Vec<Arc<dyn EntityBase>> {
        self.entity_index
            .query_types(&self.entities, *aabb, matches)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .collect()
    }

    // Gets all Player entities at a Box
    pub fn get_players_at_box(&self, aabb: &BoundingBox) -> Vec<Arc<Player>> {
        self.entity_index
            .query_players(&self.players.load(), *aabb)
            .inspect(|player| entity_islands::check_reached(player.entity_id()))
            .collect()
    }

    /// Retrieves a player by their unique UUID.
    ///
    /// This function searches the world's active player list for a player with the specified UUID.
    /// If found, it returns an `Arc<Player>` reference to the player. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the player to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<Player>>` containing the player if found, or `None` if not.
    pub fn get_player_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<Player>> {
        self.entity_index
            .player_by_uuid(&self.players.load_full(), id)
            .inspect(|player| entity_islands::check_reached(player.entity_id()))
    }

    /// Retrieves an entity by their unique UUID.
    ///
    /// This function searches the world's entities for one with the specified UUID.
    /// If found, it returns an `Arc<dyn EntityBase>` reference to that entity. Otherwise, it returns `None`.
    ///
    /// # Arguments
    ///
    /// * `id`: The UUID of the entity to retrieve.
    ///
    /// # Returns
    ///
    /// An `Option<Arc<dyn EntityBase>>` containing the player if found, or `None` if not.
    pub fn get_entity_by_uuid(&self, id: uuid::Uuid) -> Option<Arc<dyn EntityBase>> {
        self.entity_index
            .by_uuid(&self.entities, id)
            .inspect(|entity| entity_islands::check_reached(entity.get_entity().entity_id))
            .or_else(|| {
                self.get_player_by_uuid(id)
                    .map(|player| player as Arc<dyn EntityBase>)
            })
    }

    /// Gets a list of players whose location equals the given position in the world.
    ///
    /// It iterates through the players in the world and checks their location. If the player's location matches the
    /// given position, it will add this to a `Vec` which it later returns. If no
    /// player was found in that position, it will just return an empty `Vec`.
    ///
    /// # Arguments
    ///
    /// * `position`: The position the function will check.
    pub fn get_players_by_pos(&self, position: BlockPos) -> Vec<Arc<Player>> {
        self.players
            .load()
            .iter()
            .filter_map(|player| {
                let player_block_pos = player.get_entity().block_pos.load().0;
                (position.0.x == player_block_pos.x
                    && position.0.y == player_block_pos.y
                    && position.0.z == player_block_pos.z)
                    .then(|| Arc::clone(player))
            })
            .collect::<_>()
    }

    /// Gets the nearby players around a given world position.
    pub fn get_nearby_players(&self, pos: Vector3<f64>, radius: f64) -> Vec<Arc<Player>> {
        let players = self.players.load();
        let nearby = self.entity_index.nearby_players(&players, pos, radius);
        for player in &nearby {
            entity_islands::check_reached(player.entity_id());
        }
        nearby
    }

    pub(crate) fn has_nearby_player(&self, pos: Vector3<f64>, radius: f64) -> bool {
        let players = self.players.load();
        let Some(slot) = self.entity_index.nearby_player_slot(&players, pos, radius) else {
            return false;
        };
        entity_islands::check_reached(players[slot].entity_id());
        true
    }

    pub(crate) fn nearest_player_distance_sq(&self, pos: Vector3<f64>) -> Option<f64> {
        self.entity_index
            .nearest_player_distance_sq(&self.players.load(), pos)
    }

    pub fn get_nearby_entities(
        &self,
        pos: Vector3<f64>,
        radius: f64,
    ) -> HashMap<uuid::Uuid, Arc<dyn EntityBase>> {
        if radius < 0.0 || radius.is_nan() {
            return HashMap::new();
        }
        let radius_squared = radius * radius;
        if !radius.is_finite() {
            return self
                .entities
                .load()
                .iter()
                .filter_map(|entity| {
                    let entity_pos = entity.get_entity().pos.load();
                    (entity_pos.squared_distance_to_vec(&pos) <= radius_squared).then(|| {
                        entity_islands::check_reached(entity.get_entity().entity_id);
                        (entity.get_entity().entity_uuid, entity.clone())
                    })
                })
                .collect();
        }
        let pad = radius + 1.0;
        let area = BoundingBox::new(
            Vector3::new(pos.x - pad, pos.y - pad, pos.z - pad),
            Vector3::new(pos.x + pad, pos.y + pad, pos.z + pad),
        );
        self.entity_index
            .query_registered(&self.entities, area)
            .filter_map(|entity| {
                let entity_pos = entity.get_entity().pos.load();
                (entity_pos.squared_distance_to_vec(&pos) <= radius_squared).then(|| {
                    entity_islands::check_reached(entity.get_entity().entity_id);
                    (entity.get_entity().entity_uuid, entity)
                })
            })
            .collect()
    }

    /// Closest player that satisfies `predicate`. Unlike [`Self::get_closest_player`], a nearer
    /// player failing the predicate does not hide a farther one that passes it.
    pub fn get_nearest_player(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        predicate: impl Fn(&Arc<Player>) -> bool,
    ) -> Option<Arc<Player>> {
        if radius < 0.0 || radius.is_nan() {
            return None;
        }
        let radius_squared = radius * radius;
        let registry = self.players.load_full();
        let mut best: Option<(f64, Arc<Player>)> = None;
        let mut consider = |player: &Arc<Player>| {
            let dist_sq = player.get_entity().pos.load().squared_distance_to_vec(&pos);
            if dist_sq <= radius_squared {
                entity_islands::check_reached(player.entity_id());
                if best.as_ref().is_none_or(|(best_sq, _)| dist_sq < *best_sq) && predicate(player)
                {
                    best = Some((dist_sq, player.clone()));
                }
            }
        };
        if radius.is_finite() {
            let pad = radius + 1.0;
            self.entity_index.for_each_player_in_xz(
                &registry,
                pos.x - pad,
                pos.x + pad,
                pos.z - pad,
                pos.z + pad,
                &mut consider,
            );
        } else {
            for player in registry.iter() {
                consider(player);
            }
        }
        best.map(|(_, player)| player)
    }

    /// Closest entity that satisfies `predicate`. See [`Self::get_nearest_player`] for why this is
    /// not [`Self::get_closest_entity`] followed by a check.
    pub fn get_nearest_entity(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        entity_types: Option<&[&'static EntityType]>,
        predicate: impl Fn(&Arc<dyn EntityBase>) -> bool,
    ) -> Option<Arc<dyn EntityBase>> {
        if radius < 0.0 || radius.is_nan() {
            return None;
        }
        let radius_squared = radius * radius;
        let mut best: Option<(f64, Arc<dyn EntityBase>)> = None;
        let mut consider = |entity: Arc<dyn EntityBase>| {
            let dist_sq = entity.get_entity().pos.load().squared_distance_to_vec(&pos);
            if dist_sq <= radius_squared {
                entity_islands::check_reached(entity.get_entity().entity_id);
                if entity_types.is_none_or(|types| types.contains(&entity.get_entity().entity_type))
                    && best.as_ref().is_none_or(|(best_sq, _)| dist_sq < *best_sq)
                    && predicate(&entity)
                {
                    best = Some((dist_sq, entity));
                }
            }
        };
        if radius.is_finite() {
            let pad = radius + 1.0;
            let area = BoundingBox::new(
                Vector3::new(pos.x - pad, pos.y - pad, pos.z - pad),
                Vector3::new(pos.x + pad, pos.y + pad, pos.z + pad),
            );
            for entity in self
                .entity_index
                .query_types_pure(&self.entities, area, |entity_type| {
                    entity_types.is_none_or(|types| types.contains(&entity_type))
                })
            {
                consider(entity);
            }
        } else {
            for entity in self.entities.load().iter() {
                consider(entity.clone());
            }
        }
        best.map(|(_, entity)| entity)
    }

    pub fn get_closest_player(&self, pos: Vector3<f64>, radius: f64) -> Option<Arc<Player>> {
        self.get_nearest_player(pos, radius, |_| true)
    }

    /// Gets the closest entity to a position, with optional filtering by entity type.
    ///
    /// # Arguments
    ///
    /// * `pos` - The position to search around.
    /// * `radius` - The radius to search within.
    /// * `entity_types` - Optional array of entity types to filter by. If None, all entity types are included.
    ///
    /// # Returns
    ///
    /// The closest entity that matches the filter criteria, or None if no entities are found.
    pub fn get_closest_entity(
        &self,
        pos: Vector3<f64>,
        radius: f64,
        entity_types: Option<&[&'static EntityType]>,
    ) -> Option<Arc<dyn EntityBase>> {
        self.get_nearest_entity(pos, radius, entity_types, |_| true)
    }

    /// Adds entities to the provided [`Vec`] that satisfy a particular condition and are
    /// present in the provided [`BoundingBox`].
    ///
    /// # Arguments
    ///
    /// * `list`: The `Vec` to add to.
    /// * `max_list_capacity`: The maximum capacity of `list` for adding entities. If this limit is reached, no more
    ///   entities will be added to the list. If `list` already reaches this limit, nothing happens.
    /// * `bounding_box`: The bounding box to filter any added entities.
    /// * `predicate`: A predicate function, which has to be `true` for an entity to be added to the list.
    pub fn extend_entities_in_box_where(
        &self,
        list: &mut Vec<Arc<dyn EntityBase>>,
        max_list_capacity: usize,
        bounding_box: BoundingBox,
        predicate: impl Fn(&dyn EntityBase) -> bool,
    ) {
        if list.len() >= max_list_capacity {
            return;
        }
        for player in self
            .entity_index
            .query_players(&self.players.load(), bounding_box)
        {
            if predicate(player.as_ref()) {
                entity_islands::check_reached(player.entity_id());
                list.push(player);
                if list.len() > max_list_capacity {
                    return;
                }
            }
        }
        for entity in self.entity_index.query(&self.entities, bounding_box) {
            if predicate(entity.as_ref()) {
                entity_islands::check_reached(entity.get_entity().entity_id);
                list.push(entity);
                if list.len() > max_list_capacity {
                    return;
                }
            }
        }
    }

    /// Adds entities to the provided [`Vec`] that satisfy a particular condition.
    ///
    /// # Arguments
    ///
    /// * `list`: The `Vec` to add to.
    /// * `max_list_capacity`: The maximum capacity of `list` for adding entities. If this limit is reached, no more
    ///   entities will be added to the list. If `list` already reaches this limit, nothing happens.
    /// * `predicate`: A predicate function, which has to be `true` for an entity to be added to the list.
    pub fn extend_entities_where(
        &self,
        list: &mut Vec<Arc<dyn EntityBase>>,
        max_list_capacity: usize,
        predicate: impl Fn(&dyn EntityBase) -> bool,
    ) {
        if list.len() >= max_list_capacity {
            return;
        }
        // Loop the players.
        for player in self.players.load().iter() {
            if !predicate(player.as_ref()) {
                continue;
            }
            entity_islands::check_reached(player.entity_id());
            // We add the player to the list.
            list.push(player.clone());
            // Check if the list is too big.
            if list.len() > max_list_capacity {
                return;
            }
        }
        // Same with entities.
        for entity in self.entities.load().iter() {
            if !predicate(entity.as_ref()) {
                continue;
            }
            entity_islands::check_reached(entity.get_entity().entity_id);
            list.push(entity.clone());
            if list.len() > max_list_capacity {
                return;
            }
            // TODO: Implement ender dragon handling
        }
    }

    /// A random living player in this world.
    #[must_use]
    pub fn get_random_player(&self) -> Option<Arc<Player>> {
        let players: Vec<_> = self
            .players
            .load()
            .iter()
            .filter(|player| player.living_entity.entity.is_alive())
            .cloned()
            .collect();
        players.choose(&mut rng()).cloned()
    }
}
