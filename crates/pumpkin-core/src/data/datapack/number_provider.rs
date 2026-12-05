use rand::{Rng, RngExt};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// Number providers used by `villager_trade` files.
///
/// Vanilla stores these as `ContextIntProvider` and `ContextFloatProvider`
/// holders: a bare number is an inline constant, anything else is a typed
/// object. The kinds implemented here need nothing but a random source.
/// `score`, `storage`, `environment_attribute`, `conditional`,
/// `number_dispatcher` and `enchantment_level` need a loot context and are
/// rejected at load time, as are provider id references.
///
/// Evaluation mirrors `ContextIntProvider#getInt` and
/// `ContextFloatProvider#getFloat`: arithmetic errors are reported by the
/// unsafe variants and only the outermost public call turns them into `0`.
#[derive(Clone, Debug, PartialEq)]
pub enum ContextIntProvider {
    Constant(i32),
    Uniform {
        min: Box<Self>,
        max: Box<Self>,
    },
    Binomial {
        n: Box<Self>,
        p: Box<ContextFloatProvider>,
    },
    Sum(Vec<Self>),
    Product(Vec<Self>),
    Minimum(Vec<Self>),
    Maximum(Vec<Self>),
    Average(Vec<Self>),
    Difference {
        left: Box<Self>,
        right: Box<Self>,
    },
    Quotient {
        left: Box<Self>,
        right: Box<Self>,
    },
    FloorQuotient {
        left: Box<Self>,
        right: Box<Self>,
    },
    Modulus {
        left: Box<Self>,
        right: Box<Self>,
    },
    FloorModulus {
        left: Box<Self>,
        right: Box<Self>,
    },
    Absolute(Box<Self>),
    Negate(Box<Self>),
    Power {
        base: Box<Self>,
        exponent: Box<Self>,
    },
    FromFloat(Box<ContextFloatProvider>),
    WeightedList(Vec<(Self, i32)>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ContextFloatProvider {
    Constant(f32),
    Uniform {
        min: Box<Self>,
        max: Box<Self>,
    },
    Sum(Vec<Self>),
    Product(Vec<Self>),
    Minimum(Vec<Self>),
    Maximum(Vec<Self>),
    Average(Vec<Self>),
    Difference {
        left: Box<Self>,
        right: Box<Self>,
    },
    Quotient {
        left: Box<Self>,
        right: Box<Self>,
    },
    Modulus {
        left: Box<Self>,
        right: Box<Self>,
    },
    Absolute(Box<Self>),
    Negate(Box<Self>),
    Power {
        base: Box<Self>,
        exponent: Box<Self>,
    },
    FromInt(Box<ContextIntProvider>),
    Round(Box<Self>),
    Floor(Box<Self>),
    Ceiling(Box<Self>),
    Truncate(Box<Self>),
    SquareRoot(Box<Self>),
    Sine(Box<Self>),
    Cosine(Box<Self>),
    Length(Vec<Self>),
    WeightedList(Vec<(Self, i32)>),
}

impl ContextIntProvider {
    /// Evaluates the provider, matching `ContextIntProvider#getInt`.
    #[must_use]
    pub fn get_int(&self, rng: &mut impl Rng) -> i32 {
        self.get_int_unsafe(rng).unwrap_or(0)
    }

    fn get_int_unsafe(&self, rng: &mut impl Rng) -> Option<i32> {
        match self {
            Self::Constant(value) => Some(*value),
            Self::Uniform { min, max } => {
                let (min, max) = (min.get_int_unsafe(rng)?, max.get_int_unsafe(rng)?);
                if min >= max {
                    Some(min)
                } else {
                    Some(rng.random_range(min..=max))
                }
            }
            Self::Binomial { n, p } => {
                let n = n.get_int_unsafe(rng)?;
                let p = p.get_float_or_throw(rng)?;
                let mut result = 0;
                for _ in 0..n.max(0) {
                    if rng.random::<f32>() < p {
                        result += 1;
                    }
                }
                Some(result)
            }
            Self::Sum(inputs) => {
                let mut sum = 0i64;
                for input in inputs {
                    sum = sum.wrapping_add(i64::from(input.get_int_unsafe(rng)?));
                }
                long_to_int_safe(sum)
            }
            Self::Product(inputs) => {
                let mut product = 1i64;
                for input in inputs {
                    product = product.wrapping_mul(i64::from(input.get_int_unsafe(rng)?));
                }
                long_to_int_safe(product)
            }
            Self::Minimum(inputs) => inputs
                .iter()
                .map(|input| input.get_int_unsafe(rng))
                .try_fold(i32::MAX, |min, value| Some(min.min(value?))),
            Self::Maximum(inputs) => inputs
                .iter()
                .map(|input| input.get_int_unsafe(rng))
                .try_fold(i32::MIN, |max, value| Some(max.max(value?))),
            Self::Average(inputs) => {
                let mut sum = 0i64;
                for input in inputs {
                    sum = sum.wrapping_add(i64::from(input.get_int_unsafe(rng)?));
                }
                let count = i64::try_from(inputs.len()).ok()?;
                if count == 0 {
                    return None;
                }
                long_to_int_safe(sum / count)
            }
            Self::Difference { left, right } => left
                .get_int_unsafe(rng)?
                .checked_sub(right.get_int_unsafe(rng)?),
            Self::Quotient { left, right } => {
                let left = left.get_int_unsafe(rng)?;
                let right = right.get_int_unsafe(rng)?;
                (right != 0).then(|| left.wrapping_div(right))
            }
            Self::FloorQuotient { left, right } => {
                floor_div(left.get_int_unsafe(rng)?, right.get_int_unsafe(rng)?)
            }
            Self::Modulus { left, right } => {
                let left = left.get_int_unsafe(rng)?;
                let right = right.get_int_unsafe(rng)?;
                (right != 0).then(|| left.wrapping_rem(right))
            }
            Self::FloorModulus { left, right } => {
                floor_mod(left.get_int_unsafe(rng)?, right.get_int_unsafe(rng)?)
            }
            Self::Absolute(input) => input.get_int_unsafe(rng)?.checked_abs(),
            Self::Negate(input) => input.get_int_unsafe(rng)?.checked_neg(),
            Self::Power { base, exponent } => {
                let base = base.get_int_unsafe(rng)?;
                let exponent = exponent.get_int_unsafe(rng)?;
                if (base == 0 && exponent == 0) || exponent < 0 {
                    return None;
                }
                Some(base.checked_pow(u32::try_from(exponent).ok()?)?)
            }
            Self::FromFloat(input) => float_to_int_safe(input.get_float_unsafe(rng)?),
            Self::WeightedList(entries) => weighted_pick(entries, rng)?.get_int_unsafe(rng),
        }
    }
}

impl ContextFloatProvider {
    /// Evaluates the provider, matching `ContextFloatProvider#getFloat`.
    #[must_use]
    pub fn get_float(&self, rng: &mut impl Rng) -> f32 {
        match self.get_float_unsafe(rng) {
            Some(value) if value.is_finite() => value,
            _ => 0.0,
        }
    }

    fn get_float_unsafe(&self, rng: &mut impl Rng) -> Option<f32> {
        match self {
            Self::Constant(value) => Some(*value),
            Self::Uniform { min, max } => {
                let (min, max) = (min.get_float_unsafe(rng)?, max.get_float_unsafe(rng)?);
                if min >= max {
                    Some(min)
                } else {
                    Some(rng.random::<f32>() * (max - min) + min)
                }
            }
            Self::Sum(inputs) => {
                let mut sum = 0.0f32;
                for input in inputs {
                    sum += input.get_float_unsafe(rng)?;
                }
                Some(sum)
            }
            Self::Product(inputs) => {
                let mut product = 1.0f32;
                for input in inputs {
                    product *= input.get_float_unsafe(rng)?;
                }
                Some(product)
            }
            Self::Minimum(inputs) => float_min(inputs, rng),
            Self::Maximum(inputs) => float_max(inputs, rng),
            Self::Average(inputs) => {
                let mut sum = 0.0f32;
                for input in inputs {
                    sum += input.get_float_unsafe(rng)?;
                }
                let count = inputs.len() as f32;
                (count != 0.0).then(|| sum / count)
            }
            Self::Difference { left, right } => {
                Some(left.get_float_unsafe(rng)? - right.get_float_unsafe(rng)?)
            }
            Self::Quotient { left, right } => {
                Some(left.get_float_unsafe(rng)? / right.get_float_unsafe(rng)?)
            }
            Self::Modulus { left, right } => {
                let left = left.get_float_unsafe(rng)?;
                let right = right.get_float_unsafe(rng)?;
                Some(if right == 0.0 { f32::NAN } else { left % right })
            }
            Self::Absolute(input) => Some(input.get_float_unsafe(rng)?.abs()),
            Self::Negate(input) => Some(-input.get_float_unsafe(rng)?),
            Self::Power { base, exponent } => {
                let base = base.get_float_unsafe(rng)?;
                let exponent = exponent.get_float_unsafe(rng)?;
                Some(if base == 0.0 && exponent == 0.0 {
                    f32::NAN
                } else {
                    f64::from(base).powf(f64::from(exponent)) as f32
                })
            }
            Self::FromInt(input) => Some(input.get_int_unsafe(rng)? as f32),
            Self::Round(input) => Some(round_to_int(input.get_float_unsafe(rng)?) as f32),
            Self::Floor(input) => Some(input.get_float_unsafe(rng)?.floor()),
            Self::Ceiling(input) => Some(ceil_to_int(input.get_float_unsafe(rng)?) as f32),
            Self::Truncate(input) => {
                let value = input.get_float_unsafe(rng)?;
                Some(if value > 0.0 {
                    value.floor()
                } else {
                    value.ceil()
                })
            }
            Self::SquareRoot(input) => Some(f64::from(input.get_float_unsafe(rng)?).sqrt() as f32),
            Self::Sine(input) => Some(pumpkin_util::math::sin(input.get_float_unsafe(rng)?)),
            Self::Cosine(input) => Some(pumpkin_util::math::cos(input.get_float_unsafe(rng)?)),
            Self::Length(inputs) => {
                let mut sum_of_squares = 0.0f32;
                for input in inputs {
                    let value = input.get_float_unsafe(rng)?;
                    sum_of_squares += value * value;
                }
                Some(f64::from(sum_of_squares).sqrt() as f32)
            }
            Self::WeightedList(entries) => weighted_pick(entries, rng)?.get_float_unsafe(rng),
        }
    }

    /// Vanilla's `getFloatOrThrow`: rejects a non-finite result.
    fn get_float_or_throw(&self, rng: &mut impl Rng) -> Option<f32> {
        self.get_float_unsafe(rng).filter(|value| value.is_finite())
    }
}

/// `Math.min(float, float)`: Java propagates NaN.
fn float_min(inputs: &[ContextFloatProvider], rng: &mut impl Rng) -> Option<f32> {
    let mut value = f32::MAX;
    for input in inputs {
        let next = input.get_float_unsafe(rng)?;
        value = if value.is_nan() || next.is_nan() {
            f32::NAN
        } else {
            value.min(next)
        };
    }
    Some(value)
}

/// `Math.max(float, float)`: Java propagates NaN.
fn float_max(inputs: &[ContextFloatProvider], rng: &mut impl Rng) -> Option<f32> {
    let mut value = -f32::MAX;
    for input in inputs {
        let next = input.get_float_unsafe(rng)?;
        value = if value.is_nan() || next.is_nan() {
            f32::NAN
        } else {
            value.max(next)
        };
    }
    Some(value)
}

/// Vanilla `ContextIntProvider.longToIntSafe`: rejects values outside `i32`.
fn long_to_int_safe(value: i64) -> Option<i32> {
    i32::try_from(value).ok()
}

/// Vanilla `ContextIntProvider.floatToIntSafe`: rejects non-finite values and
/// values outside `i32`.
fn float_to_int_safe(value: f32) -> Option<i32> {
    if value.is_finite() {
        long_to_int_safe(value as i64)
    } else {
        None
    }
}

/// `Math.floorDiv`/`Math.floorDivExact`.
const fn floor_div(left: i32, right: i32) -> Option<i32> {
    if right == 0 || (left == i32::MIN && right == -1) {
        return None;
    }
    let quotient = left.wrapping_div(right);
    let remainder = left.wrapping_rem(right);
    Some(if remainder != 0 && ((remainder < 0) != (right < 0)) {
        quotient - 1
    } else {
        quotient
    })
}

/// `Math.floorMod`.
const fn floor_mod(left: i32, right: i32) -> Option<i32> {
    if right == 0 {
        return None;
    }
    let remainder = left.wrapping_rem(right);
    Some(if remainder != 0 && ((remainder < 0) != (right < 0)) {
        remainder + right
    } else {
        remainder
    })
}

/// `Math.round(float)`: `(int) floor(value + 0.5)`, NaN becomes 0.
fn round_to_int(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    (f64::from(value) + 0.5)
        .floor()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// `Mth.ceil(float)`: `(int) Math.ceil(value)`, NaN becomes 0.
fn ceil_to_int(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    f64::from(value)
        .ceil()
        .clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// `WeightedList#getRandomOrThrow` over one provider per entry.
fn weighted_pick<'a, T>(entries: &'a [(T, i32)], rng: &mut impl Rng) -> Option<&'a T> {
    let total: i64 = entries.iter().map(|(_, weight)| i64::from(*weight)).sum();
    if total <= 0 {
        return None;
    }
    let mut pick = rng.random_range(0..total);
    for (value, weight) in entries {
        let weight = i64::from(*weight);
        if pick < weight {
            return Some(value);
        }
        pick -= weight;
    }
    None
}

impl<'de> Deserialize<'de> for ContextIntProvider {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        parse_int(&Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

impl<'de> Deserialize<'de> for ContextFloatProvider {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        parse_float(&Value::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

type Object = serde_json::Map<String, Value>;

fn parse_int(value: &Value) -> Result<ContextIntProvider, String> {
    if let Some(number) = value.as_f64() {
        return number_to_int(number)
            .map(ContextIntProvider::Constant)
            .ok_or_else(|| format!("number provider {number} is outside the int range"));
    }
    let object = object(value)?;
    let raw_type = provider_type(object)?;
    let provider_type = raw_type.strip_prefix("minecraft:").unwrap_or(raw_type);
    let provider = match provider_type {
        "constant" => ContextIntProvider::Constant(i32_of(object, "value")?),
        "uniform" => ContextIntProvider::Uniform {
            min: Box::new(parse_int(field(object, "min")?)?),
            max: Box::new(parse_int(field(object, "max")?)?),
        },
        "binomial" => ContextIntProvider::Binomial {
            n: Box::new(parse_int(field(object, "n")?)?),
            p: Box::new(parse_float(field(object, "p")?)?),
        },
        "add" => ContextIntProvider::Sum(parse_int_inputs(object)?),
        "mul" => ContextIntProvider::Product(parse_int_inputs(object)?),
        "min" => ContextIntProvider::Minimum(parse_int_inputs(object)?),
        "max" => ContextIntProvider::Maximum(parse_int_inputs(object)?),
        "avg" => ContextIntProvider::Average(parse_int_inputs(object)?),
        "sub" => ContextIntProvider::Difference {
            left: Box::new(parse_int(field(object, "left")?)?),
            right: Box::new(parse_int(field(object, "right")?)?),
        },
        "div" => ContextIntProvider::Quotient {
            left: Box::new(parse_int(field(object, "left")?)?),
            right: Box::new(parse_int(field(object, "right")?)?),
        },
        "floor_div" => ContextIntProvider::FloorQuotient {
            left: Box::new(parse_int(field(object, "left")?)?),
            right: Box::new(parse_int(field(object, "right")?)?),
        },
        "mod" => ContextIntProvider::Modulus {
            left: Box::new(parse_int(field(object, "left")?)?),
            right: Box::new(parse_int(field(object, "right")?)?),
        },
        "floor_mod" => ContextIntProvider::FloorModulus {
            left: Box::new(parse_int(field(object, "left")?)?),
            right: Box::new(parse_int(field(object, "right")?)?),
        },
        "abs" => ContextIntProvider::Absolute(Box::new(parse_int(field(object, "input")?)?)),
        "negate" => ContextIntProvider::Negate(Box::new(parse_int(field(object, "input")?)?)),
        "pow" => ContextIntProvider::Power {
            base: Box::new(parse_int(field(object, "base")?)?),
            exponent: Box::new(parse_int(field(object, "exponent")?)?),
        },
        "from_float" => {
            ContextIntProvider::FromFloat(Box::new(parse_float(field(object, "input")?)?))
        }
        "weighted_list" => ContextIntProvider::WeightedList(parse_weighted(object, parse_int)?),
        _ => return Err(unsupported(raw_type)),
    };
    Ok(provider)
}

fn parse_float(value: &Value) -> Result<ContextFloatProvider, String> {
    if let Some(number) = value.as_f64() {
        return Ok(ContextFloatProvider::Constant(number as f32));
    }
    let object = object(value)?;
    let raw_type = provider_type(object)?;
    let provider_type = raw_type.strip_prefix("minecraft:").unwrap_or(raw_type);
    let provider = match provider_type {
        "constant" => ContextFloatProvider::Constant(f32_of(object, "value")?),
        "uniform" => ContextFloatProvider::Uniform {
            min: Box::new(parse_float(field(object, "min")?)?),
            max: Box::new(parse_float(field(object, "max")?)?),
        },
        "add" => ContextFloatProvider::Sum(parse_float_inputs(object)?),
        "mul" => ContextFloatProvider::Product(parse_float_inputs(object)?),
        "min" => ContextFloatProvider::Minimum(parse_float_inputs(object)?),
        "max" => ContextFloatProvider::Maximum(parse_float_inputs(object)?),
        "avg" => ContextFloatProvider::Average(parse_float_inputs(object)?),
        "length" => ContextFloatProvider::Length(parse_float_inputs(object)?),
        "sub" => ContextFloatProvider::Difference {
            left: Box::new(parse_float(field(object, "left")?)?),
            right: Box::new(parse_float(field(object, "right")?)?),
        },
        "div" => ContextFloatProvider::Quotient {
            left: Box::new(parse_float(field(object, "left")?)?),
            right: Box::new(parse_float(field(object, "right")?)?),
        },
        "mod" => ContextFloatProvider::Modulus {
            left: Box::new(parse_float(field(object, "left")?)?),
            right: Box::new(parse_float(field(object, "right")?)?),
        },
        "abs" => ContextFloatProvider::Absolute(Box::new(parse_float(field(object, "input")?)?)),
        "negate" => ContextFloatProvider::Negate(Box::new(parse_float(field(object, "input")?)?)),
        "pow" => ContextFloatProvider::Power {
            base: Box::new(parse_float(field(object, "base")?)?),
            exponent: Box::new(parse_float(field(object, "exponent")?)?),
        },
        "from_int" => ContextFloatProvider::FromInt(Box::new(parse_int(field(object, "input")?)?)),
        "round" => ContextFloatProvider::Round(Box::new(parse_float(field(object, "input")?)?)),
        "floor" => ContextFloatProvider::Floor(Box::new(parse_float(field(object, "input")?)?)),
        "ceil" => ContextFloatProvider::Ceiling(Box::new(parse_float(field(object, "input")?)?)),
        "truncate" => {
            ContextFloatProvider::Truncate(Box::new(parse_float(field(object, "input")?)?))
        }
        "sqrt" => ContextFloatProvider::SquareRoot(Box::new(parse_float(field(object, "input")?)?)),
        "sin" => ContextFloatProvider::Sine(Box::new(parse_float(field(object, "input")?)?)),
        "cos" => ContextFloatProvider::Cosine(Box::new(parse_float(field(object, "input")?)?)),
        "weighted_list" => ContextFloatProvider::WeightedList(parse_weighted(object, parse_float)?),
        _ => return Err(unsupported(raw_type)),
    };
    Ok(provider)
}

fn parse_weighted<T>(
    object: &Object,
    parse: impl Fn(&Value) -> Result<T, String>,
) -> Result<Vec<(T, i32)>, String> {
    let entries = object
        .get("distribution")
        .and_then(Value::as_array)
        .filter(|entries| !entries.is_empty())
        .ok_or_else(|| "number provider `distribution` must be a non-empty list".to_string())?;
    entries
        .iter()
        .map(|entry| {
            let entry = entry
                .as_object()
                .ok_or_else(|| "weighted list entry must be an object".to_string())?;
            let weight = i32_of(entry, "weight")?;
            if weight < 0 {
                return Err(format!("weighted list weight {weight} is negative"));
            }
            Ok((parse(field(entry, "data")?)?, weight))
        })
        .collect()
}

/// `Codec.INT` reads any JSON number through `Number.intValue`, which
/// truncates toward zero.
pub(crate) fn number_to_int(number: f64) -> Option<i32> {
    if !number.is_finite() {
        return None;
    }
    let truncated = number.trunc();
    (f64::from(i32::MIN) <= truncated && truncated <= f64::from(i32::MAX))
        .then_some(truncated as i32)
}

fn object(value: &Value) -> Result<&Object, String> {
    value
        .as_object()
        .ok_or_else(|| "number provider must be a number or an object".to_string())
}

fn provider_type(object: &Object) -> Result<&str, String> {
    object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| "number provider is missing `type`".to_string())
}

fn field<'a>(object: &'a Object, key: &str) -> Result<&'a Value, String> {
    object
        .get(key)
        .ok_or_else(|| format!("number provider is missing `{key}`"))
}

fn i32_of(object: &Object, key: &str) -> Result<i32, String> {
    field(object, key)?
        .as_f64()
        .and_then(number_to_int)
        .ok_or_else(|| format!("number provider `{key}` must be an integer"))
}

fn f32_of(object: &Object, key: &str) -> Result<f32, String> {
    let number = field(object, key)?
        .as_f64()
        .ok_or_else(|| format!("number provider `{key}` must be a number"))?;
    Ok(number as f32)
}

fn inputs(object: &Object) -> Result<&Vec<Value>, String> {
    object
        .get("inputs")
        .and_then(Value::as_array)
        .filter(|inputs| !inputs.is_empty())
        .ok_or_else(|| "number provider `inputs` must be a non-empty list".to_string())
}

fn parse_int_inputs(object: &Object) -> Result<Vec<ContextIntProvider>, String> {
    inputs(object)?.iter().map(parse_int).collect()
}

fn parse_float_inputs(object: &Object) -> Result<Vec<ContextFloatProvider>, String> {
    inputs(object)?.iter().map(parse_float).collect()
}

fn unsupported(provider_type: &str) -> String {
    format!("unsupported number provider type `{provider_type}`")
}

#[cfg(test)]
mod tests {
    use rand::SeedableRng;
    use rand::rngs::StdRng;
    use serde_json::json;

    use super::*;

    fn int(value: Value) -> ContextIntProvider {
        serde_json::from_value(value).expect("provider should parse")
    }

    fn float(value: Value) -> ContextFloatProvider {
        serde_json::from_value(value).expect("provider should parse")
    }

    #[test]
    fn bare_numbers_are_constants() {
        let mut rng = StdRng::seed_from_u64(0);
        assert_eq!(int(json!(7)).get_int(&mut rng), 7);
        assert_eq!(float(json!(0.25)).get_float(&mut rng), 0.25);
    }

    #[test]
    fn integral_floats_are_accepted_as_ints() {
        let mut rng = StdRng::seed_from_u64(0);
        assert_eq!(int(json!(2.0)).get_int(&mut rng), 2);
        assert_eq!(int(json!(2.9)).get_int(&mut rng), 2);
    }

    #[test]
    fn uniform_stays_in_range_and_hits_both_ends() {
        let mut rng = StdRng::seed_from_u64(0);
        let provider = int(json!({"type": "minecraft:uniform", "min": 2, "max": 4}));
        let mut seen = [false; 5];
        for _ in 0..256 {
            let value = provider.get_int(&mut rng);
            assert!((2..=4).contains(&value), "{value} out of range");
            seen[value as usize] = true;
        }
        assert!(seen[2] && seen[3] && seen[4]);
    }

    #[test]
    fn nested_arithmetic_matches_vanilla_operators() {
        let mut rng = StdRng::seed_from_u64(0);
        let provider = int(json!({
            "type": "minecraft:add",
            "inputs": [1, {"type": "minecraft:mul", "inputs": [2, 3]}]
        }));
        assert_eq!(provider.get_int(&mut rng), 7);

        let provider = float(json!({
            "type": "minecraft:div",
            "left": {"type": "minecraft:from_int", "input": 3},
            "right": 2
        }));
        assert_eq!(provider.get_float(&mut rng), 1.5);
    }

    #[test]
    fn an_error_inside_an_aggregate_zeroes_the_whole_provider() {
        let mut rng = StdRng::seed_from_u64(0);
        let provider = int(json!({
            "type": "minecraft:add",
            "inputs": [5, {"type": "minecraft:div", "left": 1, "right": 0}]
        }));
        assert_eq!(provider.get_int(&mut rng), 0);
        assert_eq!(
            int(json!({"type": "minecraft:div", "left": 1, "right": 0})).get_int(&mut rng),
            0
        );
        assert_eq!(
            float(json!({"type": "minecraft:sqrt", "input": -1.0})).get_float(&mut rng),
            0.0
        );
    }

    #[test]
    fn floor_division_and_modulus_match_java_for_negative_divisors() {
        let mut rng = StdRng::seed_from_u64(0);
        let eval = |value, rng: &mut StdRng| int(value).get_int(rng);

        assert_eq!(
            eval(
                json!({"type": "minecraft:floor_div", "left": 7, "right": -2}),
                &mut rng
            ),
            -4
        );
        assert_eq!(
            eval(
                json!({"type": "minecraft:floor_div", "left": -7, "right": 2}),
                &mut rng
            ),
            -4
        );
        assert_eq!(
            eval(
                json!({"type": "minecraft:floor_mod", "left": 7, "right": -2}),
                &mut rng
            ),
            -1
        );
        assert_eq!(
            eval(
                json!({"type": "minecraft:floor_mod", "left": -7, "right": -2}),
                &mut rng
            ),
            -1
        );
        assert_eq!(
            eval(
                json!({"type": "minecraft:floor_mod", "left": -7, "right": 2}),
                &mut rng
            ),
            1
        );
        assert_eq!(
            eval(
                json!({"type": "minecraft:floor_div", "left": 1, "right": 0}),
                &mut rng
            ),
            0
        );
    }

    #[test]
    fn rejects_unsupported_and_malformed_providers() {
        let context = serde_json::from_value::<ContextIntProvider>(
            json!({"type": "minecraft:score", "target": "this", "score": "x"}),
        );
        let reason = context.expect_err("score needs a loot context").to_string();
        assert!(reason.contains("unsupported number provider type `minecraft:score`"));

        let missing = serde_json::from_value::<ContextIntProvider>(
            json!({"type": "minecraft:uniform", "min": 1}),
        );
        assert!(missing.is_err());

        let reference =
            serde_json::from_value::<ContextIntProvider>(json!("minecraft:some_provider"));
        assert!(reference.is_err());
    }

    #[test]
    fn weighted_list_only_picks_entries_with_weight() {
        let mut rng = StdRng::seed_from_u64(0);
        let provider = int(json!({
            "type": "minecraft:weighted_list",
            "distribution": [
                {"data": 1, "weight": 0},
                {"data": 2, "weight": 1}
            ]
        }));
        for _ in 0..16 {
            assert_eq!(provider.get_int(&mut rng), 2);
        }
    }
}
