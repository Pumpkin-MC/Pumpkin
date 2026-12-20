use crate::pumpkin::plugin::uuid::Uuid;
use pumpkin_plugin_host::uuid::Uuid as HostUuid;

pub trait UuidExt {
    fn from_wit(uuid: &Uuid) -> uuid::Uuid;
    fn to_wit(uuid: &uuid::Uuid) -> Uuid;
}

impl UuidExt for Uuid {
    fn from_wit(uuid: &Uuid) -> uuid::Uuid {
        HostUuid::from(*uuid).into()
    }

    fn to_wit(uuid: &uuid::Uuid) -> Uuid {
        HostUuid::from(*uuid).into()
    }
}
