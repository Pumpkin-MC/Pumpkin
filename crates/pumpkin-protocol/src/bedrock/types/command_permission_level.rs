use crate::serial::PacketWrite;

/// Command permission level determining allowed command execution scope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PacketWrite)]
#[repr(u8)]
pub enum CommandPermissionLevel {
    Any = 0,
    GameDirectors = 1,
    Admin = 2,
    Host = 3,
    Owner = 4,
    Internal = 5,
}

#[allow(clippy::to_string_trait_impl)]
impl ToString for CommandPermissionLevel {
    fn to_string(&self) -> String {
        match self {
            Self::Any => "any",
            Self::GameDirectors => "gamedirectors",
            Self::Admin => "admin",
            Self::Host => "host",
            Self::Owner => "owner",
            Self::Internal => "internal",
        }
        .into()
    }
}
