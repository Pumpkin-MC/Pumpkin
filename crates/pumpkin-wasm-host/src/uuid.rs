use crate::pumpkin::plugin::uuid::Uuid;
use pumpkin_plugin_host::uuid::Uuid as HostUuid;

impl From<Uuid> for uuid::Uuid {
    fn from(value: Uuid) -> Self {
        HostUuid::from(value).into()
    }
}

impl From<uuid::Uuid> for Uuid {
    fn from(value: uuid::Uuid) -> Self {
        HostUuid::from(value).into()
    }
}
