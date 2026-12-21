use crate::serial::PacketRead;

/// Registration entry for service-signed audio content.
#[derive(Debug, PacketRead)]
pub struct AudioContentRegistrationEntry {
    #[serial(min_length = 1, max_length = 36)]
    pub audio_content_id: String,
    #[serial(max_length = 32768)]
    pub shared_metadata: String,
    #[serial(max_length = 32768)]
    pub server_content: String,
    #[serial(max_length = 32768)]
    pub playback_content: String,
}
