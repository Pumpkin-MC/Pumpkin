use crate::assets::read_data_dir;
use crate::worldgen::providers::{float_provider, height_provider, int_provider};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use serde_json::Value;
use std::collections::BTreeMap;

pub fn build() -> TokenStream {
    let carvers: BTreeMap<String, Value> = read_data_dir("worldgen/carver");

    let mut carver_instances = Vec::new();

    for (name, data) in carvers {
        let variant_name = format_ident!("{}", name.to_uppercase());
        let carver_type = data["type"].as_str().unwrap_or("");

        let prob = data["probability"].as_f64().unwrap_or(0.0) as f32;
        let y = height_provider(&data["y"]);

        let additional = match carver_type {
            "minecraft:cave" => {
                let count = int_provider(&data["count"]);
                let horizontal_radius_multiplier =
                    float_provider(&data["horizontal_radius_multiplier"]);
                let vertical_radius_multiplier =
                    float_provider(&data["vertical_radius_multiplier"]);
                let floor_level = float_provider(&data["floor_level"]);
                let room_vertical_radius_multiplier =
                    float_provider(&data["room_vertical_radius_multiplier"]);
                let start_vertical_radius_multiplier =
                    if data.get("start_vertical_radius_multiplier").is_some() {
                        float_provider(&data["start_vertical_radius_multiplier"])
                    } else {
                        quote! { FloatProvider::Constant(1.0) }
                    };
                let thickness = float_provider(&data["thickness"]);
                let weird_thickness_bias = data["weird_thickness_bias"].as_bool().unwrap_or(false);

                quote! {
                    CarverAdditionalConfig::Cave(CaveCarverConfig {
                        count: #count,
                        horizontal_radius_multiplier: #horizontal_radius_multiplier,
                        vertical_radius_multiplier: #vertical_radius_multiplier,
                        floor_level: #floor_level,
                        room_vertical_radius_multiplier: #room_vertical_radius_multiplier,
                        start_vertical_radius_multiplier: #start_vertical_radius_multiplier,
                        thickness: #thickness,
                        weird_thickness_bias: #weird_thickness_bias,
                    })
                }
            }
            "minecraft:canyon" => {
                let vertical_rotation = float_provider(&data["vertical_rotation"]);
                let shape = &data["shape"];
                let distance_factor = float_provider(&shape["distance_factor"]);
                let thickness = float_provider(&shape["thickness"]);
                let width_smoothness = shape["width_smoothness"].as_i64().unwrap_or(0) as i32;
                let horizontal_radius_factor = float_provider(&shape["horizontal_radius_factor"]);
                let vertical_radius_default_factor = shape["vertical_radius_default_factor"]
                    .as_f64()
                    .unwrap_or(0.0) as f32;
                let vertical_radius_center_factor = shape["vertical_radius_center_factor"]
                    .as_f64()
                    .unwrap_or(0.0) as f32;
                let y_scale = float_provider(&shape["y_scale"]);

                quote! {
                    CarverAdditionalConfig::Canyon(CanyonCarverConfig {
                        vertical_rotation: #vertical_rotation,
                        shape: CanyonShapeConfig {
                            distance_factor: #distance_factor,
                            thickness: #thickness,
                            width_smoothness: #width_smoothness,
                            horizontal_radius_factor: #horizontal_radius_factor,
                            vertical_radius_default_factor: #vertical_radius_default_factor,
                            vertical_radius_center_factor: #vertical_radius_center_factor,
                            y_scale: #y_scale,
                        }
                    })
                }
            }
            _ => quote! { CarverAdditionalConfig::Cave(CaveCarverConfig::default()) },
        };

        carver_instances.push(quote! {
            pub const #variant_name: CarverConfig = CarverConfig {
                probability: #prob,
                y: #y,
                additional: #additional,
            };
        });
    }

    quote! {
        use pumpkin_util::math::float_provider::{
            ClampedNormalFloatProvider, ConstantFloatProvider, FloatProvider, NormalFloatProvider,
            TrapezoidFloatProvider, UniformFloatProvider,
        };
        use pumpkin_util::math::int_provider::{
            BiasedToBottomIntProvider, ConstantIntProvider, IntProvider, NormalIntProvider,
            UniformIntProvider, VeryBiasedToBottomIntProvider,
        };
        use pumpkin_util::y_offset::{AboveBottom, Absolute, BelowTop, RelativeToSeaLevel, YOffset};

        #[derive(Clone, Debug)]
        pub enum HeightProvider {
            Uniform(UniformHeightProvider),
            Trapezoid(TrapezoidHeightProvider),
            VeryBiasedToBottom(VeryBiasedToBottomHeightProvider),
        }

        #[derive(Clone, Debug)]
        pub struct UniformHeightProvider {
            pub min_inclusive: YOffset,
            pub max_inclusive: YOffset,
        }

        #[derive(Clone, Debug)]
        pub struct TrapezoidHeightProvider {
            pub min_inclusive: YOffset,
            pub max_inclusive: YOffset,
            pub plateau: Option<i32>,
        }

        #[derive(Clone, Debug)]
        pub struct VeryBiasedToBottomHeightProvider {
            pub min_inclusive: YOffset,
            pub max_inclusive: YOffset,
            pub inner: Option<std::num::NonZero<u32>>,
        }

        #[derive(Clone, Debug)]
        pub struct CaveCarverConfig {
            pub count: IntProvider,
            pub horizontal_radius_multiplier: FloatProvider,
            pub vertical_radius_multiplier: FloatProvider,
            pub floor_level: FloatProvider,
            pub room_vertical_radius_multiplier: FloatProvider,
            pub start_vertical_radius_multiplier: FloatProvider,
            pub thickness: FloatProvider,
            pub weird_thickness_bias: bool,
        }

        impl CaveCarverConfig {
            #[must_use]
            pub const fn default() -> Self {
                Self {
                    count: IntProvider::Constant(1),
                    horizontal_radius_multiplier: FloatProvider::Constant(1.0),
                    vertical_radius_multiplier: FloatProvider::Constant(1.0),
                    floor_level: FloatProvider::Constant(-0.7),
                    room_vertical_radius_multiplier: FloatProvider::Constant(0.5),
                    start_vertical_radius_multiplier: FloatProvider::Constant(1.0),
                    thickness: FloatProvider::Constant(1.0),
                    weird_thickness_bias: false,
                }
            }
        }

        #[derive(Clone, Debug)]
        pub struct CanyonShapeConfig {
            pub distance_factor: FloatProvider,
            pub thickness: FloatProvider,
            pub width_smoothness: i32,
            pub horizontal_radius_factor: FloatProvider,
            pub vertical_radius_default_factor: f32,
            pub vertical_radius_center_factor: f32,
            pub y_scale: FloatProvider,
        }

        #[derive(Clone, Debug)]
        pub struct CanyonCarverConfig {
            pub vertical_rotation: FloatProvider,
            pub shape: CanyonShapeConfig,
        }

        #[derive(Clone, Debug)]
        pub enum CarverAdditionalConfig {
            Cave(CaveCarverConfig),
            Canyon(CanyonCarverConfig),
        }

        #[derive(Clone, Debug)]
        pub struct CarverConfig {
            pub probability: f32,
            pub y: HeightProvider,
            pub additional: CarverAdditionalConfig,
        }

        use super::*;
        #(#carver_instances)*
    }
}
