// Last verified for v2259

use pumpkin_data::bedrock_voxel_shape::{VOXEL_SHAPES_DATA, VoxelShape, VoxelShapesData};
use pumpkin_macros::packet;

use crate::serial::{PacketRead, PacketWrite};

/// Sends collision and selection voxel shapes to the client before `CStartGame`.
///
/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/packets/voxel-shapes-packet/>
#[packet(337)]
#[derive(PacketWrite)]
pub struct CVoxelShapes {
    pub shapes: Vec<SerializableVoxelShape>,

    // Official docs show this as `object`, and Endstone shows a String => RegistryHandle map
    // In practice the wire format is just a list of key-value pairs. For simplicity,
    // we use a Vec here. This can be changed in the future if needed.
    pub name_map: Vec<VoxelShapeNameMapEntry>,

    pub custom_shape_count: u16,
}

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/voxel-shapes-serializable-voxel-shape/>
#[derive(PacketWrite)]
pub struct SerializableVoxelShape {
    pub cells: SerializableCells,
    #[serial(min_items = 1, max_items = 128)]
    pub x_coordinates: Vec<f32>,
    #[serial(min_items = 1, max_items = 128)]
    pub y_coordinates: Vec<f32>,
    #[serial(min_items = 1, max_items = 128)]
    pub z_coordinates: Vec<f32>,
}

#[derive(PacketWrite, PacketRead)]
pub struct SerializableCells {
    #[serial(maximum = 127)]
    pub x_size: u8,
    #[serial(maximum = 127)]
    pub y_size: u8,
    #[serial(maximum = 127)]
    pub z_size: u8,
    #[serial(max_items = 256048)]
    pub storage: Vec<u8>,
}

/// Newtype used for the items in `CVoxelShape.name_map`. Diverges from docs a bit (see note on field).
#[derive(PacketWrite)]
pub struct VoxelShapeNameMapEntry(pub String, pub RegistryHandle);

/// <https://mojang.github.io/bedrock-protocol-docs/1.26.71/types/voxel-shapes-registry-handle/>
#[derive(PacketWrite, Copy, Clone, PartialEq, Eq)]
pub struct RegistryHandle(pub u16);

// Conversions from codegen'd initializers

impl From<&VoxelShape> for SerializableVoxelShape {
    fn from(shape: &VoxelShape) -> Self {
        Self {
            cells: SerializableCells {
                x_size: shape.x_size,
                y_size: shape.y_size,
                z_size: shape.z_size,
                storage: shape.storage.to_vec(),
            },
            x_coordinates: shape.x_coordinates.to_vec(),
            y_coordinates: shape.y_coordinates.to_vec(),
            z_coordinates: shape.z_coordinates.to_vec(),
        }
    }
}

impl From<&VoxelShapesData> for CVoxelShapes {
    fn from(data: &VoxelShapesData) -> Self {
        Self {
            shapes: data
                .shapes
                .iter()
                .map(SerializableVoxelShape::from)
                .collect(),
            name_map: data
                .names
                .iter()
                .map(|&(name, handle)| {
                    VoxelShapeNameMapEntry(name.to_owned(), RegistryHandle(handle))
                })
                .collect(),
            custom_shape_count: data.custom_shape_count,
        }
    }
}

impl CVoxelShapes {
    pub fn vanilla() -> Self {
        (&VOXEL_SHAPES_DATA).into()
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    use crate::{
        codec::var_uint::VarUInt,
        serial::{PacketRead, PacketWrite},
    };

    use super::*;

    fn read_str(cursor: &mut Cursor<&[u8]>) -> String {
        let len = VarUInt::read(cursor).unwrap().0 as usize;
        let mut buf = vec![0u8; len];
        cursor.read_exact(&mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    fn read_f32_vec(cursor: &mut Cursor<&[u8]>) -> Vec<f32> {
        let len = VarUInt::read(cursor).unwrap().0 as usize;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(f32::read(cursor).unwrap());
        }
        out
    }

    #[test]
    fn voxel_shapes_wire_payload_decodes_cleanly() {
        let mut encoded = Vec::new();
        CVoxelShapes::vanilla().write(&mut encoded).unwrap();

        let mut cursor = Cursor::new(encoded.as_slice());
        let shape_count = VarUInt::read(&mut cursor).unwrap().0 as usize;
        assert_eq!(shape_count, pumpkin_data::bedrock_voxel_shape::SHAPE_COUNT);

        for _ in 0..shape_count {
            let x_size = u8::read(&mut cursor).unwrap();
            let y_size = u8::read(&mut cursor).unwrap();
            let z_size = u8::read(&mut cursor).unwrap();

            let storage_len = VarUInt::read(&mut cursor).unwrap().0 as usize;
            let mut storage = vec![0u8; storage_len];
            cursor.read_exact(&mut storage).unwrap();

            let x_coords = read_f32_vec(&mut cursor);
            let y_coords = read_f32_vec(&mut cursor);
            let z_coords = read_f32_vec(&mut cursor);
            assert_eq!(x_coords.len(), usize::from(x_size) + 1);
            assert_eq!(y_coords.len(), usize::from(y_size) + 1);
            assert_eq!(z_coords.len(), usize::from(z_size) + 1);
        }

        let name_map_count = VarUInt::read(&mut cursor).unwrap().0 as usize;
        assert_eq!(
            name_map_count,
            pumpkin_data::bedrock_voxel_shape::NAME_MAP_COUNT
        );
        let mut empty_handle = None;
        for _ in 0..name_map_count {
            let name = read_str(&mut cursor);
            let handle = u16::read(&mut cursor).unwrap();
            assert!(usize::from(handle) < shape_count);
            if name == "minecraft:empty" {
                empty_handle = Some(handle);
            }
        }
        assert_eq!(empty_handle, Some(0));

        let custom_shape_count = u16::read(&mut cursor).unwrap();
        assert_eq!(custom_shape_count, 0);
        assert_eq!(cursor.position() as usize, encoded.len());
    }
}
