use crate::serial::PacketRead;

/// Registration entry for service-signed audio content.
#[derive(Debug, PacketRead)]
pub struct AudioContentRegistrationEntry {
    pub audio_content_id: String,
    pub shared_metadata: String,
    pub server_content: String,
}
