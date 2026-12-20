// Last verified for v2259

use pumpkin_macros::packet;

use crate::serial::PacketWrite;

/// Sent by the server to inform the client of login results, version compatibility, or player spawn readiness.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/play-status-packet/>
/// Inlines: <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/play-status>/
#[derive(Clone, Copy, PacketWrite)]
#[repr(i32)]
#[serial(big_endian)]
#[packet(2)]
pub enum CPlayStatus {
    /// Authentication and login succeeded; client proceeds to resource pack handshake.
    LoginSuccess,
    /// Client protocol version is older than required by the server.
    OutdatedClient,
    /// Server protocol version is older than the client version.
    OutdatedServer,
    /// Server is ready for the player to spawn into the world.
    PlayerSpawn,
    /// Client tenant ID is invalid.
    InvalidTenant,
    /// Educational edition client attempting to join a vanilla server.
    EditionMismatchEduToVanilla,
    /// Vanilla client attempting to join an educational server.
    EditionMismatchVanillaToEdu,
    /// Server is full for local split-screen sub-clients.
    ServerFullSubClient,
    /// Editor mode client attempting to join a vanilla world.
    EditorMismatchEditorToVanilla,
    /// Vanilla client attempting to join an editor world.
    EditorMismatchVanillaToEditor,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bedrock::packet_encoder::serialize_packet;

    #[test]
    fn writes_vanilla_version_rejection_codes() {
        let mut outdated_client = Vec::new();
        CPlayStatus::OutdatedClient
            .write(&mut outdated_client)
            .unwrap();
        assert_eq!(outdated_client, [0, 0, 0, 1]);

        let mut outdated_server = Vec::new();
        CPlayStatus::OutdatedServer
            .write(&mut outdated_server)
            .unwrap();
        assert_eq!(outdated_server, [0, 0, 0, 2]);

        assert_eq!(
            serialize_packet(&CPlayStatus::OutdatedServer)
                .unwrap()
                .as_ref(),
            [0xfe, 5, 2, 0, 0, 0, 2]
        );
    }
}
