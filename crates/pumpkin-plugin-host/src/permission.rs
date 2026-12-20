use pumpkin_macros::api;
use pumpkin_util::PermissionLvl;

pub const API_SINCE: &str = "0.1.0";

/// A player's permission level, from normal player to server owner.
#[api(mirror = "PermissionLvl")]
#[derive(Clone, Copy)]
pub enum PermissionLevel {
    /// Normal player.
    Zero,
    /// Moderator.
    One,
    /// Game master.
    Two,
    /// Administrator.
    Three,
    /// Owner.
    Four,
}

/// Describes the default behavior for permissions.
#[api]
pub enum PermissionDefault {
    /// Permission is not granted by default.
    Deny,
    /// Permission is granted by default.
    Allow,
    /// Permission is granted by default to operators at this level or higher.
    Op(PermissionLevel),
}

/// A child permission entry.
#[api]
pub struct PermissionChild {
    pub node: String,
    pub value: bool,
}

/// Defines a permission node in the system.
#[api]
pub struct Permission {
    /// The full node name (e.g., "minecraft:command.gamemode").
    pub node: String,
    /// Description of what this permission does.
    pub description: String,
    /// The default value of this permission.
    pub default: PermissionDefault,
    /// Children nodes that are affected by this permission.
    pub children: Vec<PermissionChild>,
}

impl From<Permission> for pumpkin_util::permission::Permission {
    fn from(permission: Permission) -> Self {
        use pumpkin_util::permission::PermissionDefault as DefaultRule;
        Self {
            node: permission.node,
            description: permission.description,
            default: match permission.default {
                PermissionDefault::Deny => DefaultRule::Deny,
                PermissionDefault::Allow => DefaultRule::Allow,
                PermissionDefault::Op(level) => DefaultRule::Op(level.into()),
            },
            children: permission
                .children
                .into_iter()
                .map(|child| (child.node, child.value))
                .collect(),
        }
    }
}

impl From<pumpkin_util::permission::Permission> for Permission {
    fn from(permission: pumpkin_util::permission::Permission) -> Self {
        Self {
            node: permission.node,
            description: permission.description,
            default: match permission.default {
                pumpkin_util::permission::PermissionDefault::Deny => PermissionDefault::Deny,
                pumpkin_util::permission::PermissionDefault::Allow => PermissionDefault::Allow,
                pumpkin_util::permission::PermissionDefault::Op(level) => {
                    PermissionDefault::Op(level.into())
                }
            },
            children: permission
                .children
                .into_iter()
                .map(|(node, value)| PermissionChild { node, value })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_util::permission::{
        Permission as UtilPermission, PermissionDefault as UtilPermissionDefault,
    };

    #[test]
    fn registered_permission_keeps_its_default_and_children() {
        let mut fly = UtilPermission::new(
            "other:fly",
            "Lets a player fly",
            UtilPermissionDefault::Op(PermissionLvl::Three),
        );
        fly.add_child("other:fly.fast", false);

        let fly = Permission::from(fly);
        assert_eq!(fly.node, "other:fly");
        assert_eq!(fly.description, "Lets a player fly");
        assert!(matches!(
            fly.default,
            PermissionDefault::Op(PermissionLevel::Three)
        ));
        assert!(matches!(
            fly.children.as_slice(),
            [PermissionChild { node, value: false }] if node == "other:fly.fast"
        ));

        let allow = UtilPermission::new("other:home", "", UtilPermissionDefault::Allow);
        assert!(matches!(
            Permission::from(allow).default,
            PermissionDefault::Allow
        ));
        let deny = UtilPermission::new("other:vanish", "", UtilPermissionDefault::Deny);
        assert!(matches!(
            Permission::from(deny).default,
            PermissionDefault::Deny
        ));
    }
}
