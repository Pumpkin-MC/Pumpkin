use std::{fs, io::Read};

use flate2::read::GzDecoder;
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

fn f32_slice_tokens(values: &[f32]) -> TokenStream {
    let items = values.iter().map(|&value| {
        let lit = Literal::f32_suffixed(value);
        quote! { #lit }
    });
    quote! { &[#(#items),*] }
}

fn u8_slice_tokens(values: &[u8]) -> TokenStream {
    let lit = Literal::byte_string(values);
    quote! { #lit }
}

pub fn build() -> TokenStream {
    let gz_bytes = fs::read("../../assets/bedrock/voxel_shapes.json.gz")
        .expect("Failed to read bedrock/voxel_shapes.json.gz");
    let mut json_str = String::new();
    GzDecoder::new(gz_bytes.as_slice())
        .read_to_string(&mut json_str)
        .expect("Failed to decompress bedrock/voxel_shapes.json.gz");

    let doc: VoxelShapesDocumentJson =
        serde_json::from_str(&json_str).expect("Failed to parse bedrock/voxel_shapes.json.gz");
    assert!(!doc.shapes.is_empty(), "voxel_shapes.json.gz has no shapes");
    assert!(
        !doc.names.is_empty(),
        "voxel_shapes.json.gz has empty name map"
    );

    let shape_count = doc.shapes.len();
    let name_map_count = doc.names.len();

    let shape_tokens = doc.shapes.iter().map(|shape| {
        assert_eq!(
            shape.x_coordinates.len(),
            usize::from(shape.cells.x_size) + 1,
            "Voxel shape xCoordinates count must equal xSize + 1"
        );
        assert_eq!(
            shape.y_coordinates.len(),
            usize::from(shape.cells.y_size) + 1,
            "Voxel shape yCoordinates count must equal ySize + 1"
        );
        assert_eq!(
            shape.z_coordinates.len(),
            usize::from(shape.cells.z_size) + 1,
            "Voxel shape zCoordinates count must equal zSize + 1"
        );

        let x_size = shape.cells.x_size;
        let y_size = shape.cells.y_size;
        let z_size = shape.cells.z_size;
        let storage = u8_slice_tokens(&shape.cells.storage);
        let x_coords = f32_slice_tokens(&shape.x_coordinates);
        let y_coords = f32_slice_tokens(&shape.y_coordinates);
        let z_coords = f32_slice_tokens(&shape.z_coordinates);

        quote! {
            VoxelShape {
                x_size: #x_size,
                y_size: #y_size,
                z_size: #z_size,
                storage: #storage,
                x_coordinates: #x_coords,
                y_coordinates: #y_coords,
                z_coordinates: #z_coords,
            }
        }
    });

    let name_map_tokens = doc.names.iter().map(|(name, &handle)| {
        assert!(
            usize::from(handle) < doc.shapes.len(),
            "Voxel shape handle {handle} for {name} out of bounds ({})",
            doc.shapes.len()
        );
        quote! {
            (#name, #handle)
        }
    });

    quote! {
        pub struct VoxelShapesData {
            pub shapes: &'static [VoxelShape],
            pub names: &'static [(&'static str, u16)],
            pub custom_shape_count: u16,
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

        pub const VOXEL_SHAPES_DATA: VoxelShapesData = VoxelShapesData {
            shapes: &[
                #(#shape_tokens),*
            ],
            names: &[
                #(#name_map_tokens),*
            ],
            custom_shape_count: 0,
        };

        pub const SHAPE_COUNT: usize = #shape_count;
        pub const NAME_MAP_COUNT: usize = #name_map_count;
    }
}
