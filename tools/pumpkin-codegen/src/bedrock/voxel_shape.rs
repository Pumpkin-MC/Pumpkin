use crate::assets::read_gzip;
use indexmap::IndexMap;
use proc_macro2::{Literal, TokenStream};
use quote::quote;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VoxelShapesDocumentJson {
    shapes: Vec<SerializableVoxelShapeJson>,
    names: IndexMap<String, u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SerializableVoxelShapeJson {
    cells: SerializableCellsJson,
    x_coordinates: Vec<f32>,
    y_coordinates: Vec<f32>,
    z_coordinates: Vec<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SerializableCellsJson {
    x_size: u8,
    y_size: u8,
    z_size: u8,
    storage: Vec<u8>,
}

fn shape_tokens(shape: &SerializableVoxelShapeJson) -> TokenStream {
    let SerializableVoxelShapeJson {
        cells,
        x_coordinates,
        y_coordinates,
        z_coordinates,
    } = shape;
    let SerializableCellsJson {
        x_size,
        y_size,
        z_size,
        storage,
    } = cells;
    for (coordinates, size) in [
        (x_coordinates, x_size),
        (y_coordinates, y_size),
        (z_coordinates, z_size),
    ] {
        assert_eq!(
            coordinates.len(),
            usize::from(*size) + 1,
            "a voxel shape needs one more coordinate than cells"
        );
    }

    let storage = Literal::byte_string(storage);
    quote! {
        VoxelShape {
            x_size: #x_size,
            y_size: #y_size,
            z_size: #z_size,
            storage: #storage,
            x_coordinates: &[#(#x_coordinates),*],
            y_coordinates: &[#(#y_coordinates),*],
            z_coordinates: &[#(#z_coordinates),*],
        }
    }
}

pub fn build() -> TokenStream {
    let doc: VoxelShapesDocumentJson =
        serde_json::from_slice(&read_gzip("bedrock/voxel_shapes.json.gz"))
            .expect("Failed to parse bedrock/voxel_shapes.json.gz");
    assert!(!doc.shapes.is_empty(), "voxel_shapes.json.gz has no shapes");
    assert!(
        !doc.names.is_empty(),
        "voxel_shapes.json.gz has empty name map"
    );

    let shapes = doc.shapes.iter().map(shape_tokens);
    let names = doc.names.iter().map(|(name, &handle)| {
        assert!(
            usize::from(handle) < doc.shapes.len(),
            "voxel shape {name} has the unknown handle {handle}"
        );
        quote! { (#name, #handle) }
    });

    quote! {
        pub struct VoxelShapesData {
            pub shapes: &'static [VoxelShape],
            /// The index into `shapes` by name.
            pub names: &'static [(&'static str, u16)],
        }

        pub struct VoxelShape {
            pub x_size: u8,
            pub y_size: u8,
            pub z_size: u8,
            pub storage: &'static [u8],
            pub x_coordinates: &'static [f32],
            pub y_coordinates: &'static [f32],
            pub z_coordinates: &'static [f32],
        }

        pub static VOXEL_SHAPES_DATA: VoxelShapesData = VoxelShapesData {
            shapes: &[#(#shapes),*],
            names: &[#(#names),*],
        };
    }
}
