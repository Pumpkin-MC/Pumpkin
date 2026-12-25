//! Builds the skin shown to other players from the data a client sends when it logs in.

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use uuid::Uuid;

use crate::bedrock::{
    packets::server::{ClientData, login::LoginSkinAnimation},
    types::{PersonaPiece, PieceTintColor, Skin, SkinAnimation, skin::parse_color},
};

/// Limit for all images and JSON of a skin together. Every other player receives them, and a
/// batch must stay below the frame size of the transport.
const MAX_SKIN_BYTES: usize = 1024 * 1024;
const MAX_ANIMATIONS: usize = 4;
const MAX_PERSONA_PIECES: usize = 64;
const MAX_ID_LENGTH: usize = 256;

/// The login names of the persona pieces in the order of their ids, starting with 1.
const PIECE_TYPES: [&str; 28] = [
    "skeleton",
    "body",
    "skin",
    "bottom",
    "feet",
    "dress",
    "top",
    "high_pants",
    "hands",
    "outerwear",
    "facial_hair",
    "mouth",
    "eyes",
    "hair",
    "hood",
    "back",
    "face_accessory",
    "head",
    "legs",
    "left_leg",
    "right_leg",
    "arms",
    "left_arm",
    "right_arm",
    "capes",
    "classic_skin",
    "emote",
    "coco",
];

impl Skin {
    /// Converts the skin of a login. Returns `None` for invalid data, which could crash the
    /// clients of other players. `skin_id` must be unique for each player and login.
    #[must_use]
    pub fn from_login(data: &ClientData, skin_id: String) -> Option<Self> {
        let (image_width, image_height, skin_data) = image(
            &data.skin_data,
            data.skin_image_width,
            data.skin_image_height,
        )?;
        if skin_data.is_empty() {
            return None;
        }
        let (cape_width, cape_height, cape_data) = image(
            &data.cape_data,
            data.cape_image_width,
            data.cape_image_height,
        )?;
        if data.animated_image_data.len() > MAX_ANIMATIONS
            || data.persona_pieces.len() > MAX_PERSONA_PIECES
            || data.piece_tint_colours.len() > MAX_PERSONA_PIECES
            || !ids(data).all(|id| id.len() <= MAX_ID_LENGTH)
        {
            return None;
        }

        let resource_patch = decode(&data.skin_resource_patch)?;
        let patch: Value = serde_json::from_slice(&resource_patch).ok()?;
        patch.get("geometry")?.get("default")?.as_str()?;

        let mut skin = Self::steve();
        let geometry_data = decode(&data.skin_geometry)?;
        // Without a geometry of its own the skin uses a standard one, which the placeholder has.
        if !geometry_data.is_empty() {
            let geometry: Value = serde_json::from_slice(&geometry_data).ok()?;
            if !geometry.is_null() {
                skin.geometry_data = geometry_data;
                if let Some(version) = engine_version(&data.skin_geometry_version) {
                    skin.geometry_data_engine_version = version;
                }
            }
        }

        skin.skin_id.clone_from(&skin_id);
        skin.full_id = skin_id;
        skin.play_fab_id.clone_from(&data.play_fab_id);
        skin.resource_patch = resource_patch;
        skin.image_width = image_width;
        skin.image_height = image_height;
        skin.skin_data = skin_data;
        skin.animations = data
            .animated_image_data
            .iter()
            .map(animation)
            .collect::<Option<_>>()?;
        skin.cape_width = cape_width;
        skin.cape_height = cape_height;
        skin.cape_data = cape_data;
        skin.cape_id.clone_from(&data.cape_id);
        skin.animation_data = decode(&data.skin_animation_data)?;
        skin.arm_size.clone_from(&data.arm_size);
        skin.skin_color = opaque_color(&data.skin_colour);
        skin.persona_pieces = data
            .persona_pieces
            .iter()
            .map(|piece| PersonaPiece {
                piece_id: piece.piece_id.clone(),
                piece_type: piece_type(&piece.piece_type),
                pack_id: Uuid::parse_str(&piece.pack_id).unwrap_or_default(),
                is_default: piece.is_default,
                product_id: piece.product_id.clone(),
            })
            .collect();
        skin.piece_tint_colors = data
            .piece_tint_colours
            .iter()
            .map(|tint| PieceTintColor {
                piece_type: tint.piece_type.clone(),
                colors: tint.colours.each_ref().map(|color| parse_color(color)),
            })
            .collect();
        skin.is_premium = data.premium_skin;
        skin.is_persona = data.persona_skin;
        skin.persona_cape_on_classic = data.cape_on_classic_skin;
        // Clients replace untrusted skins with a standard one, and custom skins never are trusted.
        skin.is_trusted = true;

        let animation_bytes: usize = skin
            .animations
            .iter()
            .map(|animation| animation.image_data.len())
            .sum();
        let bytes = animation_bytes
            + skin.skin_data.len()
            + skin.cape_data.len()
            + skin.resource_patch.len()
            + skin.geometry_data.len()
            + skin.animation_data.len();
        (bytes <= MAX_SKIN_BYTES).then_some(skin)
    }
}

/// All names and ids that are passed on to other players.
fn ids(data: &ClientData) -> impl Iterator<Item = &String> {
    let pieces = data.persona_pieces.iter();
    let tints = data.piece_tint_colours.iter();
    [&data.play_fab_id, &data.cape_id]
        .into_iter()
        .chain(pieces.flat_map(|piece| [&piece.piece_id, &piece.product_id]))
        .chain(tints.map(|tint| &tint.piece_type))
}

fn decode(data: &str) -> Option<Vec<u8>> {
    // Do not decode what is too large anyway.
    if data.len() / 4 * 3 > MAX_SKIN_BYTES + 3 {
        return None;
    }
    STANDARD.decode(data).ok()
}

/// Decodes RGBA pixels and checks them against the size of the image.
fn image(data: &str, width: i32, height: i32) -> Option<(u32, u32, Vec<u8>)> {
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
    let pixels = decode(data)?;
    let expected = u64::from(width) * u64::from(height) * 4;
    (pixels.len() as u64 == expected).then_some((width, height, pixels))
}

fn animation(data: &LoginSkinAnimation) -> Option<SkinAnimation> {
    let (image_width, image_height, image_data) =
        image(&data.image, data.image_width, data.image_height)?;
    let animation_type = u32::try_from(data.animation_type).ok()?;
    let expression_type = u32::try_from(data.animation_expression).ok()?;
    (animation_type <= 3 && expression_type <= 1 && data.frames.is_finite()).then_some(
        SkinAnimation {
            image_width,
            image_height,
            image_data,
            animation_type,
            frames: data.frames as f32,
            expression_type,
        },
    )
}

/// The version is Base64 as well, but accept a plain one too.
fn engine_version(data: &str) -> Option<Vec<u8>> {
    let is_version = |bytes: &[u8]| {
        !bytes.is_empty()
            && bytes.len() <= 32
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_digit() || *byte == b'.')
    };
    if is_version(data.as_bytes()) {
        return Some(data.as_bytes().to_vec());
    }
    decode(data).filter(|version| is_version(version))
}

/// The login sends the skin color without alpha, the packet needs ARGB.
fn opaque_color(color: &str) -> String {
    match color.strip_prefix('#') {
        Some(rgb) if rgb.len() == 6 => format!("#ff{rgb}"),
        _ => color.to_string(),
    }
}

fn piece_type(login_name: &str) -> i32 {
    let name = match login_name.strip_prefix("persona_") {
        Some("hand") => "hands",
        Some(name) => name,
        None => return 0,
    };
    PIECE_TYPES
        .iter()
        .position(|piece| *piece == name)
        .map_or(0, |index| index as i32 + 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn login() -> Value {
        json!({
            "ClientRandomId": 1, "DeviceOS": 1, "DeviceId": "", "GameVersion": "1.26.70",
            "LanguageCode": "en_US", "CurrentInputMode": 1, "DefaultInputMode": 1,
            "UIProfile": 0, "ServerAddress": "localhost:19132", "MaxViewDistance": 8,
            "SkinId": "custom", "SkinImageWidth": 64, "SkinImageHeight": 64,
            "SkinData": STANDARD.encode([7; 64 * 64 * 4]),
            "SkinResourcePatch":
                STANDARD.encode(r#"{"geometry":{"default":"geometry.persona_1"}}"#),
            "SkinGeometryData": STANDARD.encode(r#"{"format_version":"1.14.0"}"#),
            "SkinGeometryDataEngineVersion": STANDARD.encode("1.14.0"),
            "SkinColor": "#b37b62", "ArmSize": "slim", "PersonaSkin": true,
            "TrustedSkin": false,
            "PersonaPieces": [{
                "IsDefault": true, "PackId": "00112233-4455-6677-8899-aabbccddeeff",
                "PieceId": "hair", "PieceType": "persona_facial_hair", "ProductId": ""
            }],
            "PieceTintColors": [{
                "PieceType": "persona_eyes",
                "Colors": ["#ffa12722", "#ff2f1f0f", "#ff3aafd9", "#0"]
            }],
            "AnimatedImageData": [{
                "Frames": 2.0, "Image": STANDARD.encode([9; 32 * 64 * 4]), "ImageWidth": 32,
                "ImageHeight": 64, "Type": 1, "AnimationExpression": 1
            }]
        })
    }

    fn convert(login: Value) -> Option<Skin> {
        Skin::from_login(&serde_json::from_value(login).unwrap(), "id".to_string())
    }

    #[test]
    fn login_skin_is_converted() {
        let skin = convert(login()).unwrap();
        assert_eq!(skin.skin_id, "id");
        assert_eq!(skin.skin_data, [7; 64 * 64 * 4]);
        assert_eq!(skin.geometry_data, br#"{"format_version":"1.14.0"}"#);
        assert_eq!(skin.geometry_data_engine_version, b"1.14.0");
        assert_eq!(skin.skin_color, "#ffb37b62");
        assert_eq!(skin.persona_pieces[0].piece_type, 11);
        assert_eq!(skin.piece_tint_colors[0].colors[3], 0);
        assert_eq!(skin.animations[0].image_height, 64);
        assert!(skin.is_persona && skin.is_trusted);
    }

    #[test]
    fn invalid_login_skins_are_rejected() {
        for (field, value) in [
            ("SkinImageHeight", json!(32)),
            ("CapeId", json!("x".repeat(MAX_ID_LENGTH + 1))),
            ("SkinImageWidth", json!(-64)),
            ("SkinData", json!("")),
            ("SkinData", json!("not base64")),
            ("CapeData", json!(STANDARD.encode([1; 4]))),
            (
                "SkinAnimationData",
                json!(STANDARD.encode(vec![1; MAX_SKIN_BYTES - 1000])),
            ),
            ("SkinResourcePatch", json!(STANDARD.encode("{}"))),
            ("SkinGeometryData", json!(STANDARD.encode("{"))),
            (
                "SkinGeometryData",
                json!(STANDARD.encode("[".repeat(10_000))),
            ),
        ] {
            let mut login = login();
            login[field] = value;
            assert!(convert(login).is_none(), "{field}");
        }
    }

    #[test]
    fn missing_geometry_uses_the_standard_one() {
        for geometry in ["", "null"] {
            let mut login = login();
            login["SkinGeometryData"] = json!(STANDARD.encode(geometry));
            let skin = convert(login).unwrap();
            assert_eq!(skin.geometry_data, Skin::steve().geometry_data);
        }
    }
}
