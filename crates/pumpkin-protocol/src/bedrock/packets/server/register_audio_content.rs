// Last verified for v2259

use pumpkin_macros::packet;

use crate::{bedrock::types::AudioContentRegistrationEntry, serial::PacketRead};

/// Sent by the client to register service-signed audio content for the authenticated player session.
#[derive(Debug, PacketRead)]
#[packet(360)]
pub struct SRegisterAudioContent {
    #[serial(max_items = 64)]
    pub registrations: Vec<AudioContentRegistrationEntry>,
}
