use std::io::{Error, Write};

use uuid::Uuid;

use crate::{
    bedrock::types::{PersonaPiece, PieceTintColor, SkinAnimation},
    codec::var_uint::VarUInt,
    serial::{PacketRead, PacketWrite},
};

const WIDE_SKIN_RESOURCE_PATCH: &[u8] = br#"{"geometry":{"default":"geometry.humanoid.custom"}}"#;
const SLIM_SKIN_RESOURCE_PATCH: &[u8] =
    br#"{"geometry":{"default":"geometry.humanoid.customSlim"}}"#;
const DEFAULT_SKIN_GEOMETRY: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/bedrock/player_geometry.json"
));

#[derive(Clone)]
pub struct Skin {
    pub skin_id: String,
    pub play_fab_id: String,
    pub resource_patch: Vec<u8>,
    pub image_width: u32,
    pub image_height: u32,
    pub skin_data: Vec<u8>,
    pub animations: Vec<SkinAnimation>,
    pub cape_width: u32,
    pub cape_height: u32,
    pub cape_data: Vec<u8>,
    pub geometry_data: Vec<u8>,
    pub animation_data: Vec<u8>,
    pub geometry_data_engine_version: Vec<u8>,
    pub cape_id: String,
    pub full_id: String,
    pub arm_size: String,
    pub skin_color: String,
    pub persona_pieces: Vec<PersonaPiece>,
    pub piece_tint_colors: Vec<PieceTintColor>,
    pub is_premium: bool,
    pub is_persona: bool,
    pub persona_cape_on_classic: bool,
    pub is_primary_user: bool,
    pub override_appearance: bool,
    pub is_trusted: bool,
    pub profile_hash: String,
}

impl Skin {
    #[must_use]
    pub fn steve() -> Self {
        Self {
            skin_id: "Standard_Custom".to_string(),
            play_fab_id: String::new(),
            resource_patch: WIDE_SKIN_RESOURCE_PATCH.to_vec(),
            image_width: 64,
            image_height: 64,
            // 64 * 64 * 4 = 16384 bytes of raw RGBA data
            // Fill with 255 so the skin is visible (solid white) instead of invisible (transparent)
            skin_data: vec![255; 16384],
            animations: Vec::new(),
            cape_width: 0,
            cape_height: 0,
            cape_data: Vec::new(),
            geometry_data: DEFAULT_SKIN_GEOMETRY.to_vec(),
            animation_data: Vec::new(),
            geometry_data_engine_version: b"1.26.40".to_vec(),
            cape_id: String::new(),
            full_id: "Standard_Custom".to_string(),
            arm_size: "wide".to_string(),
            skin_color: "#0".to_string(),
            persona_pieces: Vec::new(),
            piece_tint_colors: Vec::new(),
            is_premium: true,
            is_persona: false,
            persona_cape_on_classic: false,
            is_primary_user: false,
            override_appearance: true,
            is_trusted: true,
            profile_hash: String::new(),
        }
    }

    /// Selects the standard wide or slim player geometry while preserving the
    /// rest of the serialized skin.
    pub fn set_slim(&mut self, slim: bool) {
        self.arm_size = if slim { "slim" } else { "wide" }.to_string();
        self.resource_patch = if slim {
            SLIM_SKIN_RESOURCE_PATCH
        } else {
            WIDE_SKIN_RESOURCE_PATCH
        }
        .to_vec();
    }

    pub(in crate::bedrock) fn skip(data: &mut &[u8]) -> Option<()> {
        skip_bytes(data)?; // skin ID
        skip_bytes(data)?; // resource patch
        <[u32; 2]>::read(data).ok()?; // image dimensions
        skip_bytes(data)?;
        for _ in 0..VarUInt::read(data).ok()?.0 {
            <[u32; 2]>::read(data).ok()?;
            skip_bytes(data)?;
            VarUInt::read(data).ok()?;
            f32::read(data).ok()?;
            VarUInt::read(data).ok()?;
        }
        <[u32; 2]>::read(data).ok()?; // cape dimensions
        for _ in 0..6 {
            skip_bytes(data)?; // cape, geometry, engine version, animation, cape ID, full ID
        }
        u8::read(data).ok()?; // arm size
        i32::read(data).ok()?; // skin color
        for _ in 0..VarUInt::read(data).ok()?.0 {
            skip_bytes(data)?;
            i32::read(data).ok()?;
            Uuid::read(data).ok()?;
            bool::read(data).ok()?;
            skip_bytes(data)?;
        }
        for _ in 0..VarUInt::read(data).ok()?.0 {
            skip_bytes(data)?;
            <[i32; 4]>::read(data).ok()?; // colors
        }
        <[bool; 5]>::read(data).ok()?; // skin flags
        skip_bytes(data)?; // trusted
        skip_bytes(data) // profile hash
    }
}

pub(in crate::bedrock) fn skip_bytes(data: &mut &[u8]) -> Option<()> {
    let len = VarUInt::read(data).ok()?.0 as usize;
    data.split_off(..len)?;
    Some(())
}

pub(super) fn parse_color(color: &str) -> i32 {
    let value = color.trim_start_matches('#');
    u32::from_str_radix(value, 16).unwrap_or_default() as i32
}
impl PacketWrite for Skin {
    fn write<W: Write>(&self, writer: &mut W) -> Result<(), Error> {
        self.skin_id.write(writer)?;
        VarUInt(self.resource_patch.len() as u32).write(writer)?;
        writer.write_all(&self.resource_patch)?;
        self.image_width.write(writer)?;
        self.image_height.write(writer)?;
        VarUInt(self.skin_data.len() as u32).write(writer)?;
        writer.write_all(&self.skin_data)?;
        VarUInt(self.animations.len() as u32).write(writer)?;
        for anim in &self.animations {
            anim.write(writer)?;
        }
        self.cape_width.write(writer)?;
        self.cape_height.write(writer)?;
        VarUInt(self.cape_data.len() as u32).write(writer)?;
        writer.write_all(&self.cape_data)?;
        VarUInt(self.geometry_data.len() as u32).write(writer)?;
        writer.write_all(&self.geometry_data)?;
        VarUInt(self.geometry_data_engine_version.len() as u32).write(writer)?;
        writer.write_all(&self.geometry_data_engine_version)?;
        VarUInt(self.animation_data.len() as u32).write(writer)?;
        writer.write_all(&self.animation_data)?;
        self.cape_id.write(writer)?;
        self.full_id.write(writer)?;
        u8::from(!self.arm_size.eq_ignore_ascii_case("slim")).write(writer)?;
        parse_color(&self.skin_color).write(writer)?;
        VarUInt(self.persona_pieces.len() as u32).write(writer)?;
        for piece in &self.persona_pieces {
            piece.write(writer)?;
        }
        VarUInt(self.piece_tint_colors.len() as u32).write(writer)?;
        for color in &self.piece_tint_colors {
            color.write(writer)?;
        }
        self.is_premium.write(writer)?;
        self.is_persona.write(writer)?;
        self.persona_cape_on_classic.write(writer)?;
        self.is_primary_user.write(writer)?;
        self.override_appearance.write(writer)?;
        if self.is_trusted { "True" } else { "False" }.write(writer)?;
        self.profile_hash.write(writer)
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_SKIN_GEOMETRY, SLIM_SKIN_RESOURCE_PATCH, Skin, WIDE_SKIN_RESOURCE_PATCH};

    #[test]
    fn skip_skin_respects_nested_lengths_and_rejects_truncation() -> std::io::Result<()> {
        use super::*;
        let mut skin = Skin::steve();
        skin.animations.push(SkinAnimation {
            image_width: 1,
            image_height: 1,
            image_data: vec![0; 4],
            animation_type: 1,
            frames: 2.0,
            expression_type: 0,
        });
        skin.persona_pieces.push(PersonaPiece {
            piece_id: "hat".into(),
            piece_type: 1,
            pack_id: Uuid::nil(),
            is_default: false,
            product_id: "sample".into(),
        });
        skin.piece_tint_colors.push(PieceTintColor {
            piece_type: "persona_hand".into(),
            colors: [1, 2, 3, 4],
        });
        let mut bytes = Vec::new();
        skin.write(&mut bytes)?;
        assert!(Skin::skip(&mut &bytes[..bytes.len() - 1]).is_none());
        let next = Uuid::from_u128(42);
        let start = bytes.len();
        next.write(&mut bytes)?;
        let mut data = bytes.as_slice();
        assert!(Skin::skip(&mut data).is_some());
        assert_eq!(data, &bytes[start..]);
        Ok(())
    }

    #[test]
    fn fallback_skin_contains_the_geometry_it_references() {
        let skin = Skin::steve();

        assert_eq!(skin.resource_patch, WIDE_SKIN_RESOURCE_PATCH);
        assert_eq!(skin.geometry_data, DEFAULT_SKIN_GEOMETRY);
        assert!(
            String::from_utf8_lossy(&skin.geometry_data)
                .contains(r#""identifier":"geometry.humanoid.custom""#)
        );
        assert!(skin.override_appearance);
        assert!(skin.is_trusted);
    }

    #[test]
    fn slim_fallback_skin_references_the_slim_geometry() {
        let mut skin = Skin::steve();
        skin.set_slim(true);

        assert_eq!(skin.arm_size, "slim");
        assert_eq!(skin.resource_patch, SLIM_SKIN_RESOURCE_PATCH);
        assert!(
            String::from_utf8_lossy(&skin.geometry_data)
                .contains(r#""identifier":"geometry.humanoid.customSlim""#)
        );
    }
}
