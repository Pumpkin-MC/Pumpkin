// Last verified for v2259

use pumpkin_macros::packet;
use serde::Deserialize;
use std::io::{Error, ErrorKind, Read};

use crate::{MAX_PACKET_DATA_SIZE, codec::var_uint::VarUInt, serial::PacketRead};

/// Sent by the client to initiate the login handshake, containing authentication tokens and device information.
#[packet(1)]
pub struct SLogin {
    // https://mojang.github.io/bedrock-protocol-docs/html/LoginPacket.html
    //#[serial(big_endian)]
    /// Protocol version spoken by the connecting client.
    pub protocol_version: i32,

    // https://mojang.github.io/bedrock-protocol-docs/html/connectionRequest.html
    /// Chain of JSON Web Tokens containing identity and Xbox Live authentication claims.
    pub jwt: Vec<u8>,
    /// Raw client data JWT carrying skin parameters, device details, and locale settings.
    pub raw_token: Vec<u8>,
}

/// Reads a Bedrock connection request (`VarUInt` length + LE-u32 JWT + LE-u32 raw client token),
/// shared between `Login` (ID 1) and `SubClientLogin` (ID 94).
pub(crate) fn read_connection_request<R: Read>(
    reader: &mut R,
) -> Result<(Vec<u8>, Vec<u8>), Error> {
    let connection_request_len = VarUInt::read(reader)?.0 as usize;
    if connection_request_len > MAX_PACKET_DATA_SIZE {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!(
                "Connection request length {connection_request_len} exceeds limit {MAX_PACKET_DATA_SIZE}"
            ),
        ));
    }

    let mut remaining = connection_request_len;
    if remaining < 4 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("Connection request too short ({remaining} bytes) for JWT length"),
        ));
    }
    let jwt_len = u32::read(reader)? as usize;
    remaining -= 4;
    if jwt_len > remaining {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("JWT length {jwt_len} exceeds remaining connection request bytes {remaining}"),
        ));
    }
    let mut jwt = vec![0; jwt_len];
    reader.read_exact(&mut jwt)?;
    remaining -= jwt_len;

    if remaining < 4 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("Connection request too short ({remaining} bytes) for raw token length"),
        ));
    }
    let raw_token_len = u32::read(reader)? as usize;
    remaining -= 4;
    if raw_token_len > remaining {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!(
                "Raw token length {raw_token_len} exceeds remaining connection request bytes {remaining}"
            ),
        ));
    }
    let mut raw_token = vec![0; raw_token_len];
    reader.read_exact(&mut raw_token)?;
    remaining -= raw_token_len;

    if remaining != 0 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            format!("Connection request has {remaining} unexpected trailing bytes"),
        ));
    }

    Ok((jwt, raw_token))
}

impl PacketRead for SLogin {
    fn read<R: Read>(reader: &mut R) -> Result<Self, Error> {
        let protocol_version = i32::read_be(reader)?;
        let (jwt, raw_token) = read_connection_request(reader)?;

        Ok(Self {
            protocol_version,
            jwt,
            raw_token,
        })
    }
}
#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct LoginSkinAnimation {
    pub frames: f64,
    pub image: String,
    pub image_height: i32,
    pub image_width: i32,
    #[serde(rename = "Type")]
    pub animation_type: i32, // 'type' is a reserved keyword in Rust
    pub animation_expression: i32,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct LoginPersonaPiece {
    #[serde(rename = "IsDefault")]
    pub is_default: bool,
    #[serde(rename = "PackId")]
    pub pack_id: String,
    #[serde(rename = "PieceId")]
    pub piece_id: String,
    pub piece_type: String,
    #[serde(rename = "ProductId")]
    pub product_id: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct LoginPersonaPieceTintColour {
    #[serde(rename = "Colors")]
    pub colours: [String; 4],
    pub piece_type: String,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct ClientData {
    pub client_random_id: i64,
    #[serde(rename = "DeviceOS")]
    pub device_os: i32,
    #[serde(rename = "DeviceId")]
    pub device_id: String,
    pub game_version: String,
    pub language_code: String,
    pub current_input_mode: i32,
    pub default_input_mode: i32,
    #[serde(rename = "UIProfile")]
    pub ui_profile: i32,
    pub server_address: String,

    #[serde(default)]
    pub device_model: String,
    #[serde(rename = "GuiScale", default)]
    pub gui_scale: i32,
    #[serde(rename = "ClientIsEditorCapable", default)]
    pub client_is_editor_capable: bool,
    #[serde(rename = "ClientEditorConnectionIntent", default)]
    pub client_editor_connection_intent: i32,
    pub max_view_distance: i32,
    #[serde(default)]
    pub memory_tier: i32,
    #[serde(default)]
    pub platform_type: i32,
    #[serde(default)]
    pub graphics_mode: i32,
    #[serde(default)]
    pub compatible_with_client_side_chunk_gen: bool,

    #[serde(rename = "PlatformOfflineId", default)]
    pub platform_offline_id: String,
    #[serde(rename = "PlatformOnlineId", default)]
    pub platform_online_id: String,
    #[serde(rename = "PlatformUserId", default)]
    pub platform_user_id: String,
    #[serde(rename = "SelfSignedId", default)]
    pub self_signed_id: String,
    #[serde(rename = "PlayFabId", default)]
    pub play_fab_id: String,
    #[serde(default)]
    pub third_party_name: String,
    #[serde(default)]
    pub third_party_name_only: bool,

    #[serde(rename = "SkinId", default)]
    pub skin_id: String,
    #[serde(default)]
    pub skin_data: String,
    #[serde(default)]
    pub skin_image_height: i32,
    #[serde(default)]
    pub skin_image_width: i32,
    #[serde(rename = "SkinColor", default)]
    pub skin_colour: String,
    #[serde(default)]
    pub arm_size: String,
    #[serde(default)]
    pub persona_skin: bool,
    #[serde(default)]
    pub premium_skin: bool,
    #[serde(default)]
    pub trusted_skin: bool,
    #[serde(default)]
    pub override_skin: bool,

    #[serde(default)]
    pub cape_data: String,
    #[serde(rename = "CapeId", default)]
    pub cape_id: String,
    #[serde(default)]
    pub cape_image_height: i32,
    #[serde(default)]
    pub cape_image_width: i32,
    #[serde(default)]
    pub cape_on_classic_skin: bool,
    #[serde(rename = "SkinGeometryData", default)]
    pub skin_geometry: String,
    #[serde(rename = "SkinGeometryDataEngineVersion", default)]
    pub skin_geometry_version: String,
    #[serde(default)]
    pub skin_resource_patch: String,

    #[serde(default)]
    pub animated_image_data: Vec<LoginSkinAnimation>,
    #[serde(default)]
    pub skin_animation_data: String,
    #[serde(default)]
    pub persona_pieces: Vec<LoginPersonaPiece>,
    #[serde(rename = "PieceTintColors", default)]
    pub piece_tint_colours: Vec<LoginPersonaPieceTintColour>,
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use crate::serial::{PacketRead, PacketWrite};

    use super::*;

    #[test]
    fn reads_raw_token_larger_than_two_mib() {
        const RAW_TOKEN_LEN: usize = 2 * 1024 * 1024 + 1;
        let jwt = b"{}";
        let client_token = vec![0x41; RAW_TOKEN_LEN];
        let connection_request_len = 4 + jwt.len() + 4 + client_token.len();
        let mut input = Vec::new();

        2225i32
            .write_be(&mut input)
            .expect("write protocol version");
        VarUInt(connection_request_len as u32)
            .write(&mut input)
            .expect("write connection request length");
        (jwt.len() as u32)
            .write(&mut input)
            .expect("write JWT length");
        input.extend_from_slice(jwt);
        (client_token.len() as u32)
            .write(&mut input)
            .expect("write raw token length");
        input.extend_from_slice(&client_token);

        let packet = SLogin::read(&mut Cursor::new(input)).expect("read login packet");

        assert_eq!(packet.protocol_version, 2225);
        assert_eq!(packet.jwt, jwt);
        assert_eq!(packet.raw_token.len(), RAW_TOKEN_LEN);
        assert_eq!(packet.raw_token, client_token);
    }
}
