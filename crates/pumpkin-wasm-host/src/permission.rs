use crate::pumpkin::plugin::permission::Permission;
use pumpkin_plugin_host::permission::Permission as HostPermission;

pub(crate) fn to_wit_permission(permission: pumpkin_util::permission::Permission) -> Permission {
    HostPermission::from(permission).into()
}
