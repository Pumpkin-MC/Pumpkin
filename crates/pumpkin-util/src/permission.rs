use dashmap::DashMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, btree_map::Entry};

/// Describes the default behaviour for permissions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionDefault {
    /// Permission is not granted by default.
    Deny,
    /// Permission is granted by default.
    Allow,
    /// Permission is granted by default to operators.
    Op(PermissionLvl),
}

/// Defines a permission node in the system.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Permission {
    /// The full node name (e.g., "minecraft:command.gamemode").
    pub node: String,
    /// Description of what this permission does.
    pub description: String,
    /// The default value of this permission.
    pub default: PermissionDefault,
    /// Children nodes that are affected by this permission.
    pub children: HashMap<String, bool>,
}

impl Permission {
    /// Creates a new `Permission` instance.
    ///
    /// # Parameters
    /// - `node`: The full permission node string (e.g., `"minecraft:command.gamemode"`).
    /// - `description`: A human-readable description of what this permission does.
    /// - `default`: The default behaviour of the permission (`PermissionDefault`).
    ///
    /// # Returns
    /// A new `Permission` with an empty set of children.
    #[must_use]
    pub fn new(node: &str, description: &str, default: PermissionDefault) -> Self {
        Self {
            node: node.to_string(),
            description: description.to_string(),
            default,
            children: HashMap::new(),
        }
    }

    /// Adds a child permission node to this permission.
    ///
    /// # Arguments
    /// * `child` - Child node name.
    /// * `value` - Whether the child is allowed by default.
    ///
    /// # Returns
    /// Mutable reference to self for chaining.
    pub fn add_child(&mut self, child: &str, value: bool) -> &mut Self {
        self.children.insert(child.to_string(), value);
        self
    }
}

/// Repository for all registered permissions in the server.
#[derive(Default)]
pub struct PermissionRegistry {
    /// All registered permissions.
    permissions: DashMap<String, Permission>,
}

impl PermissionRegistry {
    /// Creates a new empty `PermissionRegistry`.
    ///
    /// # Returns
    /// A `PermissionRegistry` with no permissions registered.
    #[must_use]
    pub fn new() -> Self {
        Self {
            permissions: DashMap::new(),
        }
    }

    /// Registers a new permission in the registry.
    ///
    /// # Parameters
    /// - `permission`: The `Permission` instance to add.
    ///
    /// # Returns
    /// - `Ok(())` if the permission was successfully registered.
    /// - `Err(String)` if a permission with the same node already exists.
    pub fn register_permission(&self, permission: Permission) -> Result<(), String> {
        if self.permissions.contains_key(&permission.node) {
            return Err(format!(
                "Permission {} is already registered",
                permission.node
            ));
        }
        self.permissions.insert(permission.node.clone(), permission);
        Ok(())
    }

    /// Registers a new permission in the registry and expects it to be registered.
    ///
    /// # Panics
    ///
    /// Panics if the permission could not be registered (if one with the same node already exists).
    ///
    /// # Parameters
    /// - `permission`: The `Permission` instance to add.
    #[allow(clippy::expect_used)]
    pub fn register_permission_or_panic(&self, permission: Permission) {
        self.register_permission(permission)
            .expect("Permission should have been registered successfully");
    }

    /// Retrieves a permission node by its name.
    ///
    /// # Parameters
    /// - `node`: The full permission node string to look up.
    ///
    /// # Returns
    /// `Some(Ref<'_, String, Permission>)` if the node exists, or `None` otherwise.
    #[must_use]
    pub fn get_permission(
        &self,
        node: &str,
    ) -> Option<dashmap::mapref::one::Ref<'_, String, Permission>> {
        self.permissions.get(node)
    }

    /// Returns a copy of every registered permission, in no particular order.
    #[must_use]
    pub fn get_permissions(&self) -> Vec<Permission> {
        self.permissions
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    /// Overrides the default behaviour of an already-registered permission.
    ///
    /// Used to apply per-command permission overrides from the server
    /// configuration after the built-in permissions have been registered.
    ///
    /// # Parameters
    /// - `node`: The full permission node string to update.
    /// - `default`: The new default behaviour to apply.
    ///
    /// # Returns
    /// - `true` if the node existed and its default was updated.
    /// - `false` if no permission with that node is registered.
    #[must_use]
    pub fn set_default(&self, node: &str, default: PermissionDefault) -> bool {
        if let Some(mut permission) = self.permissions.get_mut(node) {
            permission.default = default;
            true
        } else {
            false
        }
    }

    /// Checks whether a permission node exists in the registry.
    ///
    /// # Parameters
    /// - `node`: The permission node string to check.
    ///
    /// # Returns
    /// `true` if the node exists, `false` otherwise.
    #[must_use]
    pub fn has_permission(&self, node: &str) -> bool {
        self.permissions.contains_key(node)
    }

    /// Removes every permission node in a namespace, e.g. a plugin's own nodes on unload.
    ///
    /// Lets a plugin re-register the same nodes on reload instead of hitting
    /// "already registered".
    pub fn unregister_namespace(&self, namespace: &str) {
        let prefix = format!("{namespace}:");
        self.permissions
            .retain(|node, _| !node.starts_with(&prefix));
    }
}

/// Storage for player permissions.
#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub struct PermissionAttachment {
    /// Directly assigned permissions.
    pub permissions: HashMap<String, bool>,
}

impl PermissionAttachment {
    /// Creates a new empty `PermissionAttachment`.
    ///
    /// # Returns
    /// A `PermissionAttachment` with no permissions set.
    #[must_use]
    pub fn new() -> Self {
        Self {
            permissions: HashMap::new(),
        }
    }

    /// Sets a permission value for a specific node.
    ///
    /// # Parameters
    /// - `node`: The permission node string.
    /// - `value`: Whether the permission is granted (`true`) or denied (`false`).
    pub fn set_permission(&mut self, node: &str, value: bool) {
        self.permissions.insert(node.to_string(), value);
    }

    /// Removes a permission from this attachment.
    ///
    /// # Parameters
    /// - `node`: The permission node string to remove.
    pub fn unset_permission(&mut self, node: &str) {
        self.permissions.remove(node);
    }

    /// Checks if a permission is explicitly set.
    ///
    /// # Parameters
    /// - `node`: The permission node string to query.
    ///
    /// # Returns
    /// `Some(true)` if granted, `Some(false)` if denied, or `None` if not set.
    #[must_use]
    pub fn has_permission_set(&self, node: &str) -> Option<bool> {
        self.permissions.get(node).copied()
    }

    /// Returns a reference to all set permissions.
    ///
    /// # Returns
    /// A `&HashMap<String, bool>` containing all permission nodes and their values.
    #[must_use]
    pub const fn get_permissions(&self) -> &HashMap<String, bool> {
        &self.permissions
    }
}

/// Manager for player and server permissions.
#[derive(Default)]
pub struct PermissionManager {
    /// Global registry of permissions.
    pub registry: PermissionRegistry,
    /// Player permission attachments keyed by player UUID.
    pub attachments: DashMap<uuid::Uuid, DashMap<String, bool>>,
}

impl PermissionManager {
    /// Creates a new empty `PermissionManager`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            registry: PermissionRegistry::new(),
            attachments: DashMap::new(),
        }
    }

    /// Creates a new `PermissionManager` with an existing `PermissionRegistry`.
    #[must_use]
    pub fn with_registry(registry: PermissionRegistry) -> Self {
        Self {
            registry,
            attachments: DashMap::new(),
        }
    }

    /// Registers a new permission node in the global registry.
    pub fn register_permission(&self, permission: Permission) -> Result<(), String> {
        self.registry.register_permission(permission)
    }

    /// Registers a new permission node in the global registry or panics if already registered.
    pub fn register_permission_or_panic(&self, permission: Permission) {
        self.registry.register_permission_or_panic(permission);
    }

    /// Removes every permission node in a namespace, e.g. a plugin's own nodes on unload.
    pub fn unregister_namespace(&self, namespace: &str) {
        self.registry.unregister_namespace(namespace);
    }

    /// Retrieves a permission node by its name from the registry.
    #[must_use]
    pub fn get_permission(
        &self,
        node: &str,
    ) -> Option<dashmap::mapref::one::Ref<'_, String, Permission>> {
        self.registry.get_permission(node)
    }

    /// Overrides the default behaviour of an already-registered permission in the registry.
    #[must_use]
    pub fn set_default(&self, node: &str, default: PermissionDefault) -> bool {
        self.registry.set_default(node, default)
    }

    /// Checks whether a permission node exists in the registry.
    #[must_use]
    pub fn has_registered_permission(&self, node: &str) -> bool {
        self.registry.has_permission(node)
    }

    /// Sets a player's explicit permission.
    pub fn set_permission(&self, player_id: uuid::Uuid, node: impl Into<String>, value: bool) {
        self.attachments
            .entry(player_id)
            .or_default()
            .insert(node.into(), value);
    }

    /// Unsets a player's explicit permission.
    pub fn unset_permission(&self, player_id: &uuid::Uuid, node: &str) {
        if let Some(player_perms) = self.attachments.get(player_id) {
            player_perms.remove(node);
        }
    }

    /// Checks if a permission is explicitly set for a player.
    #[must_use]
    pub fn has_permission_set(&self, player_id: &uuid::Uuid, node: &str) -> Option<bool> {
        self.attachments
            .get(player_id)
            .and_then(|p| p.get(node).as_deref().copied())
    }

    /// Removes all permission attachments for a player.
    pub fn remove_attachment(&self, player_id: &uuid::Uuid) {
        self.attachments.remove(player_id);
    }

    /// Retrieves all explicitly assigned permissions for a player.
    #[must_use]
    pub fn get_player_permissions(&self, player_id: &uuid::Uuid) -> Option<HashMap<String, bool>> {
        self.attachments.get(player_id).map(|p| {
            p.iter()
                .map(|item| (item.key().clone(), *item.value()))
                .collect()
        })
    }

    /// Checks if a player has a specific permission.
    ///
    /// # Parameters
    /// - `player_id`: The UUID of the player.
    /// - `permission_node`: The permission node string to check (e.g., "minecraft:command.gamemode").
    /// - `player_op_level`: The operator level of the player (`PermissionLvl`).
    ///
    /// # Returns
    /// `true` if the player has the permission, `false` otherwise.
    #[must_use]
    pub fn has_permission(
        &self,
        player_id: &uuid::Uuid,
        permission_node: &str,
        player_op_level: PermissionLvl,
    ) -> bool {
        // Check explicitly set permissions
        if let Some(attachment) = self.attachments.get(player_id)
            && let Some(value) = Self::resolve_from_lookup(
                permission_node,
                |node| attachment.get(node).as_deref().copied(),
                || {
                    attachment.iter().find_map(|item| {
                        self.registry
                            .get_permission(item.key())
                            .and_then(|permission| {
                                permission.children.get(permission_node).copied()
                            })
                            .map(|child_val| *item.value() && child_val)
                    })
                },
            )
        {
            return value;
        }

        // Fall back to the default permission value
        self.default_granted(permission_node, player_op_level)
    }

    /// Returns every permission effective for a player after explicit attachments,
    /// wildcards, inherited children, and defaults, sorted by node name.
    ///
    /// Explicit attachments and children of attached registered permissions are always
    /// included with their resolved value. Registered permissions with no attachment or
    /// inherited parent are included when granted (by wildcard or default) or when a
    /// granted default is overridden to `false`.
    #[must_use]
    pub fn get_effective_permissions(
        &self,
        player_id: &uuid::Uuid,
        player_op_level: PermissionLvl,
        prefix: Option<&str>,
    ) -> Vec<(String, bool)> {
        let attachment: Option<BTreeMap<String, bool>> = self.attachments.get(player_id).map(|p| {
            p.iter()
                .map(|item| (item.key().clone(), *item.value()))
                .collect()
        });
        let matches_prefix = |node: &str| prefix.is_none_or(|p| node.starts_with(p));
        let resolve = |node: &str, default_value: bool| {
            attachment
                .as_ref()
                .and_then(|att| {
                    Self::resolve_from_lookup(
                        node,
                        |n| att.get(n).copied(),
                        || {
                            att.iter().find_map(|(parent, &parent_val)| {
                                self.registry
                                    .get_permission(parent)
                                    .and_then(|permission| permission.children.get(node).copied())
                                    .map(|child_val| parent_val && child_val)
                            })
                        },
                    )
                })
                .unwrap_or(default_value)
        };

        let mut effective = BTreeMap::new();

        if let Some(ref attachment) = attachment {
            for (node, &value) in attachment {
                if matches_prefix(node) {
                    effective.insert(node.clone(), value);
                }
            }

            // Collect children before evaluating so no two registry guards are held at once.
            let mut inherited_children = Vec::new();
            for node in attachment.keys() {
                if let Some(permission) = self.registry.get_permission(node) {
                    inherited_children.extend(
                        permission
                            .children
                            .keys()
                            .filter(|child| {
                                matches_prefix(child) && !effective.contains_key(*child)
                            })
                            .cloned(),
                    );
                }
            }
            for child in inherited_children {
                if let Entry::Vacant(slot) = effective.entry(child) {
                    let default_value = self.default_granted(slot.key(), player_op_level);
                    let value = resolve(slot.key(), default_value);
                    slot.insert(value);
                }
            }
        }

        // Snapshot registered nodes before evaluating to avoid recursive DashMap read locks.
        let registered: Vec<(String, PermissionDefault)> = self
            .registry
            .permissions
            .iter()
            .filter(|entry| matches_prefix(entry.key()) && !effective.contains_key(entry.key()))
            .map(|entry| (entry.key().clone(), entry.value().default.clone()))
            .collect();

        for (node, default) in registered {
            let default_value = Self::is_default_granted(&default, player_op_level);
            let resolved = resolve(&node, default_value);
            if default_value || resolved {
                effective.insert(node, resolved);
            }
        }

        effective.into_iter().collect()
    }

    fn resolve_from_lookup(
        permission_node: &str,
        get: impl Fn(&str) -> Option<bool>,
        inherited: impl FnOnce() -> Option<bool>,
    ) -> Option<bool> {
        // Check for the exact permission match
        if let Some(value) = get(permission_node) {
            return Some(value);
        }

        // Check parent nodes (for wildcard permissions)
        let node_parts: Vec<&str> = permission_node.split(':').collect();
        if node_parts.len() == 2 {
            let namespace = node_parts[0];
            let key_parts: Vec<&str> = node_parts[1].split('.').collect();

            // Check wildcard permissions at each level
            let mut current_node = namespace.to_string();
            if let Some(value) = get(&format!("{current_node}:*")) {
                return Some(value);
            }

            current_node.push(':');
            for (i, part) in key_parts.iter().enumerate() {
                current_node.push_str(part);

                if let Some(value) = get(&current_node) {
                    return Some(value);
                }

                if i < key_parts.len() - 1 {
                    if let Some(value) = get(&format!("{current_node}.*")) {
                        return Some(value);
                    }
                    current_node.push('.');
                }
            }
        }

        // Check for inherited permissions from parent nodes
        inherited()
    }

    fn default_granted(&self, permission_node: &str, player_op_level: PermissionLvl) -> bool {
        self.registry
            .get_permission(permission_node)
            .is_some_and(|permission| {
                Self::is_default_granted(&permission.default, player_op_level)
            })
    }

    fn is_default_granted(default: &PermissionDefault, player_op_level: PermissionLvl) -> bool {
        match default {
            PermissionDefault::Allow => true,
            PermissionDefault::Deny => false,
            PermissionDefault::Op(required_level) => player_op_level >= *required_level,
        }
    }
}

/// Represents the player's permission level
///
/// Permission levels determine the player's access to commands and server operations.
/// Each numeric level corresponds to a specific role:
/// - `Zero`: `normal`: Player can use basic commands.
/// - `One`: `moderator`: Player can bypass spawn protection.
/// - `Two`: `gamemaster`: Player or executor can use more commands and player can use command blocks.
/// - `Three`:  `admin`: Player or executor can use commands related to multiplayer management.
/// - `Four`: `owner`: Player or executor can use all of the commands, including commands related to server management.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PermissionLvl {
    /// Normal player. Can use basic commands.
    #[default]
    Zero = 0,
    /// Moderator. Can bypass spawn protection.
    One = 1,
    /// Gamemaster. Can use additional commands, including command blocks.
    Two = 2,
    /// Admin. Can manage multiplayer commands and moderate players.
    Three = 3,
    /// Owner. Full access to all commands and server management.
    Four = 4,
}

impl PartialOrd for PermissionLvl {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for PermissionLvl {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (*self as u8).cmp(&(*other as u8))
    }
}

impl Serialize for PermissionLvl {
    fn serialize<S: Serializer>(
        &self,
        serializer: S,
    ) -> Result<<S as Serializer>::Ok, <S as Serializer>::Error> {
        serializer.serialize_u8(*self as u8)
    }
}

impl<'de> Deserialize<'de> for PermissionLvl {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u8::deserialize(deserializer)?;
        match value {
            0 => Ok(Self::Zero),
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            3 => Ok(Self::Three),
            4 => Ok(Self::Four),
            _ => Err(serde::de::Error::custom(format!(
                "Invalid value for OpLevel: {value}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager_with_defaults() -> PermissionManager {
        let manager = PermissionManager::new();
        for (node, default) in [
            ("core:allow", PermissionDefault::Allow),
            ("core:deny", PermissionDefault::Deny),
            ("core:op_two", PermissionDefault::Op(PermissionLvl::Two)),
            ("core:op_four", PermissionDefault::Op(PermissionLvl::Four)),
            ("island:home", PermissionDefault::Allow),
        ] {
            manager.register_permission_or_panic(Permission::new(node, "", default));
        }
        let mut vip = Permission::new("island:vip", "", PermissionDefault::Deny);
        vip.add_child("island:fly", true)
            .add_child("island:ban", false)
            .add_child("island:team.maxsize.12", true);
        manager.register_permission_or_panic(vip);
        manager
    }

    fn assert_effective(
        manager: &PermissionManager,
        player: &uuid::Uuid,
        level: PermissionLvl,
        prefix: Option<&str>,
        expected: &[(&str, bool)],
    ) {
        let actual = manager.get_effective_permissions(player, level, prefix);
        let expected: Vec<(String, bool)> =
            expected.iter().map(|&(k, v)| (k.to_string(), v)).collect();
        assert_eq!(actual, expected);
        for (node, value) in &actual {
            assert_eq!(
                manager.has_permission(player, node, level),
                *value,
                "mismatch for {node}"
            );
        }
    }

    #[test]
    fn effective_permissions_empty_defaults_and_op_levels() {
        let player = uuid::Uuid::new_v4();
        assert_effective(
            &PermissionManager::new(),
            &player,
            PermissionLvl::Zero,
            None,
            &[],
        );

        let manager = manager_with_defaults();
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Zero,
            None,
            &[("core:allow", true), ("island:home", true)],
        );
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Two,
            None,
            &[
                ("core:allow", true),
                ("core:op_two", true),
                ("island:home", true),
            ],
        );
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Four,
            None,
            &[
                ("core:allow", true),
                ("core:op_four", true),
                ("core:op_two", true),
                ("island:home", true),
            ],
        );
    }

    #[test]
    fn effective_permissions_include_explicit_inherited_and_overrides() {
        let manager = manager_with_defaults();
        let player = uuid::Uuid::new_v4();
        for (node, value) in [
            ("island:vip", true),
            ("island:ban", true),
            ("island.team.maxsize.8", true),
            ("core:allow", false),
            ("custom:explicit_deny", false),
        ] {
            manager.set_permission(player, node, value);
        }

        assert_effective(
            &manager,
            &player,
            PermissionLvl::Zero,
            None,
            &[
                ("core:allow", false),
                ("custom:explicit_deny", false),
                ("island.team.maxsize.8", true),
                ("island:ban", true),
                ("island:fly", true),
                ("island:home", true),
                ("island:team.maxsize.12", true),
                ("island:vip", true),
            ],
        );
    }

    #[test]
    fn effective_permissions_wildcards_prefix_and_denied_parent() {
        let manager = manager_with_defaults();
        let player = uuid::Uuid::new_v4();
        manager.set_permission(player, "core:*", true);
        manager.set_permission(player, "core:op_four", false);
        manager.set_permission(player, "island:vip", true);

        // Prefix filter still discovers children whose parent is outside the prefix.
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Zero,
            Some("island:team."),
            &[("island:team.maxsize.12", true)],
        );
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Zero,
            Some("core:"),
            &[
                ("core:*", true),
                ("core:allow", true),
                ("core:deny", true),
                ("core:op_four", false),
                ("core:op_two", true),
            ],
        );

        manager.set_permission(player, "core:*", false);
        manager.unset_permission(&player, "core:op_four");
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Zero,
            Some("core:"),
            &[("core:*", false), ("core:allow", false)],
        );

        manager.set_permission(player, "island:vip", false);
        assert_effective(
            &manager,
            &player,
            PermissionLvl::Zero,
            Some("island:"),
            &[
                ("island:ban", false),
                ("island:fly", false),
                ("island:home", true),
                ("island:team.maxsize.12", false),
                ("island:vip", false),
            ],
        );
    }
}
