//! Converts the number providers of worldgen and enchantment JSON into tokens.

use proc_macro2::TokenStream;
use quote::quote;
use serde_json::Value;

use crate::names;

#[track_caller]
fn int(v: &Value, key: &str) -> i32 {
    let Some(value) = v[key].as_i64().and_then(|value| value.try_into().ok()) else {
        panic!("{key} is not an i32 in {v}");
    };
    value
}

#[track_caller]
fn float(v: &Value, key: &str) -> f32 {
    let Some(value) = v[key].as_f64() else {
        panic!("{key} is not a number in {v}");
    };
    value as f32
}

#[track_caller]
fn kind(v: &Value) -> &str {
    let Some(kind) = v["type"].as_str() else {
        panic!("provider without a type: {v}");
    };
    names::bare(kind)
}

#[track_caller]
pub fn int_provider(v: &Value) -> TokenStream {
    if v.is_number() {
        let value = v.as_i64().and_then(|value| i32::try_from(value).ok());
        let value = value.unwrap_or_else(|| panic!("{v} is not an i32"));
        return quote! { IntProvider::Constant(#value) };
    }
    let range = || (int(v, "min_inclusive"), int(v, "max_inclusive"));
    let provider = match kind(v) {
        "constant" => {
            let value = int(v, "value");
            quote! { Constant(ConstantIntProvider { value: #value }) }
        }
        "uniform" => {
            let (min, max) = range();
            quote! { Uniform(UniformIntProvider { min_inclusive: #min, max_inclusive: #max }) }
        }
        "biased_to_bottom" => {
            let (min, max) = range();
            quote! {
                BiasedToBottom(BiasedToBottomIntProvider { min_inclusive: #min, max_inclusive: #max })
            }
        }
        "very_biased_to_bottom" => {
            let (min, max) = range();
            let inner = v.get("inner").map_or(1, |_| int(v, "inner"));
            quote! { VeryBiasedToBottom(VeryBiasedToBottomIntProvider::new(#min, #max, #inner)) }
        }
        "clamped" => {
            let (min, max) = range();
            let source = int_provider(&v["source"]);
            quote! {
                Clamped(ClampedIntProvider {
                    source: Box::new(#source),
                    min_inclusive: #min,
                    max_inclusive: #max
                })
            }
        }
        "trapezoid" => {
            let (min, max, plateau) = (int(v, "min"), int(v, "max"), int(v, "plateau"));
            quote! {
                Trapezoid(TrapezoidIntProvider {
                    min_inclusive: #min,
                    max_inclusive: #max,
                    plateau: #plateau
                })
            }
        }
        "clamped_normal" => {
            let (min, max) = range();
            let (mean, deviation) = (float(v, "mean"), float(v, "deviation"));
            quote! {
                ClampedNormal(ClampedNormalIntProvider {
                    mean: #mean,
                    deviation: #deviation,
                    min_inclusive: #min,
                    max_inclusive: #max
                })
            }
        }
        "weighted_list" => {
            let entries = v["distribution"].as_array();
            let entries = entries
                .unwrap_or_else(|| panic!("weighted_list without a distribution: {v}"))
                .iter()
                .map(|entry| {
                    let data = int_provider(&entry["data"]);
                    let weight = int(entry, "weight");
                    quote! { WeightedEntry { data: #data, weight: #weight } }
                });
            quote! { WeightedList(WeightedListIntProvider { distribution: vec![#(#entries),*] }) }
        }
        other => panic!("unknown int provider {other}"),
    };
    quote! { IntProvider::Object(NormalIntProvider::#provider) }
}

#[track_caller]
pub fn float_provider(v: &Value) -> TokenStream {
    if let Some(value) = v.as_f64() {
        let value = value as f32;
        return quote! { FloatProvider::Constant(#value) };
    }
    let provider = match kind(v) {
        "constant" => {
            let value = float(v, "value");
            return quote! { FloatProvider::Constant(#value) };
        }
        "uniform" => {
            let (min, max) = (float(v, "min_inclusive"), float(v, "max_exclusive"));
            quote! { Uniform(UniformFloatProvider::new(#min, #max)) }
        }
        "trapezoid" => {
            let (min, max, plateau) = (float(v, "min"), float(v, "max"), float(v, "plateau"));
            quote! { Trapezoid(TrapezoidFloatProvider::new(#min, #max, #plateau)) }
        }
        "clamped_normal" => {
            let (mean, deviation) = (float(v, "mean"), float(v, "deviation"));
            let (min, max) = (float(v, "min"), float(v, "max"));
            quote! {
                ClampedNormal(
                    ClampedNormalFloatProvider::new(#mean, #deviation, #min, #max)
                )
            }
        }
        other => panic!("unknown float provider {other}"),
    };
    quote! { FloatProvider::Object(NormalFloatProvider::#provider) }
}

/// Vanilla allows a bare Y offset as a constant height, but the runtime has no constant provider.
// TODO: a uniform one with equal bounds uses up a random number in placed features. Only structures
// have constant heights so far, and those do not.
#[track_caller]
fn constant_height(y: &Value) -> TokenStream {
    let y = y_offset(y);
    quote! {
        HeightProvider::Uniform(UniformHeightProvider { min_inclusive: #y, max_inclusive: #y, })
    }
}

#[track_caller]
pub fn height_provider(v: &Value) -> TokenStream {
    if v.get("type").is_none() {
        return constant_height(v);
    }
    if kind(v) == "constant" {
        return constant_height(&v["value"]);
    }
    let min = y_offset(&v["min_inclusive"]);
    let max = y_offset(&v["max_inclusive"]);
    match kind(v) {
        "uniform" => quote! {
            HeightProvider::Uniform(UniformHeightProvider {
                min_inclusive: #min,
                max_inclusive: #max,
            })
        },
        "trapezoid" => {
            let plateau = names::option(v.get("plateau").map(|_| int(v, "plateau")));
            quote! {
                HeightProvider::Trapezoid(TrapezoidHeightProvider {
                    min_inclusive: #min,
                    max_inclusive: #max,
                    plateau: #plateau,
                })
            }
        }
        "very_biased_to_bottom" => {
            let inner = v.get("inner").map(|_| int(v, "inner") as u32);
            let inner = inner.map_or_else(
                || quote! { None },
                |inner| quote! { std::num::NonZero::new(#inner) },
            );
            quote! {
                HeightProvider::VeryBiasedToBottom(VeryBiasedToBottomHeightProvider {
                    min_inclusive: #min,
                    max_inclusive: #max,
                    inner: #inner,
                })
            }
        }
        other => panic!("unknown height provider {other}"),
    }
}

#[track_caller]
pub fn y_offset(v: &Value) -> TokenStream {
    let small = |key| i8::try_from(int(v, key)).unwrap_or_else(|_| panic!("{v} is out of range"));
    let large = |key| i16::try_from(int(v, key)).unwrap_or_else(|_| panic!("{v} is out of range"));
    if v.get("absolute").is_some() {
        let value = large("absolute");
        quote! { YOffset::Absolute(Absolute { absolute: #value }) }
    } else if v.get("above_bottom").is_some() {
        let value = small("above_bottom");
        quote! { YOffset::AboveBottom(AboveBottom { above_bottom: #value }) }
    } else if v.get("below_top").is_some() {
        let value = small("below_top");
        quote! { YOffset::BelowTop(BelowTop { below_top: #value }) }
    } else if v.get("relative_to_sea_level").is_some() {
        let value = large("relative_to_sea_level");
        quote! { YOffset::RelativeToSeaLevel(RelativeToSeaLevel { relative_to_sea_level: #value }) }
    } else {
        panic!("unknown y offset {v}");
    }
}
