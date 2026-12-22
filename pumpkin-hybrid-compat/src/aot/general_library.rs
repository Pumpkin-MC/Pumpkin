//! Static methods of `java.lang` the general frontend lowers in place: the exact operations of
//! `Math` and `StrictMath`, and the bit, comparison and hash methods of the boxes. The
//! transcendental functions never use the C library, which differs from the JDK in the last
//! bit: they call fdlibm, ported to the C runtime, or HotSpot's own x86_64 stubs, translated
//! into `general_libm.S`, as the JVM does.

use super::{Emitter, Kind, Value, throw};
use crate::Result;
use cafebabe::constant_pool::MemberRef;
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, condcodes::FloatCC, condcodes::IntCC, immediates::Ieee32,
    immediates::Ieee64, types,
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{Linkage, Module};

/// `IllegalArgumentException`.
pub(super) const ILLEGAL_ARGUMENT: i64 = 9;
const ARITHMETIC: i64 = 1;
/// HotSpot's libm stubs exist for x86_64 only.
const HOTSPOT: bool = cfg!(target_arch = "x86_64");

/// `Integer.sum`, `max` and `min` and their `Long` forms, which method references reach.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Combine {
    Sum,
    Max,
    Min,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum LibraryCall {
    Combine(Combine, Kind),
    Floor,
    Ceil,
    Rint,
    RoundDouble,
    RoundFloat,
    SignumDouble,
    /// `System.identityHashCode`, the hash `Object.hashCode` gives here.
    IdentityHash,
    CopySignDouble,
    CopySignFloat,
    SignumFloat,
    NextUp,
    NextDown,
    ToIntExact,
    FloorModLongInt,
    FloorDivLongInt,
    ClampLong,
    AddExactInt,
    AddExactLong,
    SubtractExactInt,
    SubtractExactLong,
    MultiplyExactInt,
    MultiplyExactLong,
    IsNanDouble,
    IsNanFloat,
    IsInfiniteDouble,
    IsInfiniteFloat,
    IsFiniteDouble,
    IsFiniteFloat,
    DoubleToRawLongBits,
    DoubleToLongBits,
    LongBitsToDouble,
    FloatToRawIntBits,
    FloatToIntBits,
    IntBitsToFloat,
    CompareDouble,
    CompareFloat,
    CompareInt,
    CompareUnsignedInt,
    CompareLong,
    CompareUnsignedLong,
    ToRadians,
    ToDegrees,
    SignumInt,
    SignumLong,
    BitCountInt,
    BitCountLong,
    LeadingZerosInt,
    LeadingZerosLong,
    HighestOneBitInt,
    TrailingZerosInt,
    TrailingZerosLong,
    HashLong,
    HashDouble,
    HashFloat,
    /// fastutil's `HashCommon.mix`, of an `int` or a `long`.
    MixInt,
    MixLong,
    /// `Character.isWhitespace(int)` and `Character.isSpaceChar(int)`.
    IsWhitespace,
    IsSpaceChar,
    /// `Character.isLetterOrDigit`, over the runtime's table of the JDK's ranges.
    IsLetterOrDigit,
    /// `Math.clamp(double, double, double)` and its `float` form.
    ClampDouble,
    ClampFloat,
    /// Guava's `IntMath.gcd`.
    Gcd,
    /// A runtime routine of one `double`, fdlibm's or HotSpot's, whose results match the JDK's
    /// bit for bit.
    Fdlibm(&'static str),
    /// A runtime routine of two `double`s, as fdlibm's `hypot` and `atan2`.
    Fdlibm2(&'static str),
    NextAfterFloat,
}

/// The call a method key names, for method references whose target is one.
pub(super) fn library_key(key: &super::Key) -> Option<LibraryCall> {
    use cafebabe::constant_pool::NameAndType;
    use std::borrow::Cow;
    library_call(&MemberRef {
        class_name: Cow::Borrowed(key.0.as_str()),
        name_and_type: NameAndType {
            name: Cow::Borrowed(key.1.as_str()),
            descriptor: Cow::Borrowed(key.2.as_str()),
        },
    })
}

pub(super) fn library_call(member: &MemberRef<'_>) -> Option<LibraryCall> {
    use LibraryCall as C;
    let class = member.class_name.as_ref();
    let name = member.name_and_type.name.as_ref();
    let descriptor = member.name_and_type.descriptor.as_ref();
    let math = class == "java/lang/Math" || class == "java/lang/StrictMath";
    Some(match (class, name, descriptor) {
        (_, "floor", "(D)D") if math => C::Floor,
        (_, "ceil", "(D)D") if math => C::Ceil,
        (_, "rint", "(D)D") if math => C::Rint,
        (_, "round", "(D)J") if math => C::RoundDouble,
        (_, "round", "(F)I") if math => C::RoundFloat,
        (_, "signum", "(D)D") if math => C::SignumDouble,
        (_, "copySign", "(DD)D") if math => C::CopySignDouble,
        (_, "copySign", "(FF)F") if math => C::CopySignFloat,
        (_, "signum", "(F)F") if math => C::SignumFloat,
        (_, "nextUp", "(D)D") if math => C::NextUp,
        (_, "nextDown", "(D)D") if math => C::NextDown,
        (_, "toIntExact", "(J)I") if math => C::ToIntExact,
        (_, "floorMod", "(JI)I") if math => C::FloorModLongInt,
        (_, "floorDiv", "(JI)J") if math => C::FloorDivLongInt,
        (_, "clamp", "(JII)I") if math => C::ClampLong,
        (_, "addExact", "(II)I") if math => C::AddExactInt,
        (_, "addExact", "(JJ)J") if math => C::AddExactLong,
        (_, "subtractExact", "(II)I") if math => C::SubtractExactInt,
        (_, "subtractExact", "(JJ)J") if math => C::SubtractExactLong,
        (_, "multiplyExact", "(II)I") if math => C::MultiplyExactInt,
        (_, "multiplyExact", "(JJ)J") if math => C::MultiplyExactLong,
        (_, "asin", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_asin"),
        (_, "acos", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_acos"),
        (_, "atan", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_atan"),
        // HotSpot's `Math` gives fdlibm's bits for these; its `exp` stub does not.
        (_, "sinh", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_sinh"),
        (_, "cosh", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_cosh"),
        (_, "expm1", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_expm1"),
        (_, "log1p", "(D)D") if math => C::Fdlibm("pumpkin_fdlibm_log1p"),
        ("java/lang/StrictMath", "exp", "(D)D") => C::Fdlibm("pumpkin_fdlibm_exp"),
        ("java/lang/StrictMath", "log", "(D)D") => C::Fdlibm("pumpkin_fdlibm_log"),
        // HotSpot's own x86_64 stubs, translated into `general_libm.S`.
        ("java/lang/Math", "sin", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_sin"),
        ("java/lang/Math", "cos", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_cos"),
        ("java/lang/Math", "tan", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_tan"),
        ("java/lang/Math", "exp", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_exp"),
        ("java/lang/Math", "log", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_log"),
        ("java/lang/Math", "log10", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_log10"),
        ("java/lang/Math", "cbrt", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_cbrt"),
        ("java/lang/Math", "tanh", "(D)D") if HOTSPOT => C::Fdlibm("pumpkin_hotspot_tanh"),
        ("java/lang/Math", "pow", "(DD)D") if HOTSPOT => C::Fdlibm2("pumpkin_hotspot_pow"),
        (_, "nextAfter", "(DD)D") if math => C::Fdlibm2("pumpkin_next_after"),
        (_, "nextAfter", "(FD)F") if math => C::NextAfterFloat,
        (_, "hypot", "(DD)D") if math => C::Fdlibm2("pumpkin_fdlibm_hypot"),
        (_, "atan2", "(DD)D") if math => C::Fdlibm2("pumpkin_fdlibm_atan2"),
        ("java/lang/Double", "isNaN", "(D)Z") => C::IsNanDouble,
        ("java/lang/Float", "isNaN", "(F)Z") => C::IsNanFloat,
        ("java/lang/Double", "isInfinite", "(D)Z") => C::IsInfiniteDouble,
        ("java/lang/Float", "isInfinite", "(F)Z") => C::IsInfiniteFloat,
        ("java/lang/Double", "isFinite", "(D)Z") => C::IsFiniteDouble,
        ("java/lang/Float", "isFinite", "(F)Z") => C::IsFiniteFloat,
        ("java/lang/Double", "doubleToRawLongBits", "(D)J") => C::DoubleToRawLongBits,
        ("java/lang/Double", "doubleToLongBits", "(D)J") => C::DoubleToLongBits,
        ("java/lang/Double", "longBitsToDouble", "(J)D") => C::LongBitsToDouble,
        ("java/lang/Float", "floatToRawIntBits", "(F)I") => C::FloatToRawIntBits,
        ("java/lang/Float", "floatToIntBits", "(F)I") => C::FloatToIntBits,
        ("java/lang/Float", "intBitsToFloat", "(I)F") => C::IntBitsToFloat,
        ("java/lang/Double", "compare", "(DD)I") => C::CompareDouble,
        ("java/lang/Float", "compare", "(FF)I") => C::CompareFloat,
        ("java/lang/Integer", "compare", "(II)I") => C::CompareInt,
        ("java/lang/Integer", "compareUnsigned", "(II)I") => C::CompareUnsignedInt,
        ("java/lang/Integer", "sum", "(II)I") => C::Combine(Combine::Sum, Kind::Int),
        ("java/lang/Integer", "max", "(II)I") => C::Combine(Combine::Max, Kind::Int),
        ("java/lang/Integer", "min", "(II)I") => C::Combine(Combine::Min, Kind::Int),
        ("java/lang/Long", "sum", "(JJ)J") => C::Combine(Combine::Sum, Kind::Long),
        ("java/lang/Long", "max", "(JJ)J") => C::Combine(Combine::Max, Kind::Long),
        ("java/lang/Long", "min", "(JJ)J") => C::Combine(Combine::Min, Kind::Long),
        ("java/lang/Long", "compare", "(JJ)I") => C::CompareLong,
        ("java/lang/Long", "compareUnsigned", "(JJ)I") => C::CompareUnsignedLong,
        (_, "toRadians", "(D)D") if math => C::ToRadians,
        (_, "toDegrees", "(D)D") if math => C::ToDegrees,
        ("java/lang/Integer", "signum", "(I)I") => C::SignumInt,
        ("java/lang/Long", "signum", "(J)I") => C::SignumLong,
        ("java/lang/Integer", "bitCount", "(I)I") => C::BitCountInt,
        ("java/lang/Long", "bitCount", "(J)I") => C::BitCountLong,
        ("java/lang/Integer", "numberOfLeadingZeros", "(I)I") => C::LeadingZerosInt,
        ("java/lang/Integer", "highestOneBit", "(I)I") => C::HighestOneBitInt,
        ("java/lang/Long", "numberOfLeadingZeros", "(J)I") => C::LeadingZerosLong,
        ("java/lang/Integer", "numberOfTrailingZeros", "(I)I") => C::TrailingZerosInt,
        ("java/lang/Long", "numberOfTrailingZeros", "(J)I") => C::TrailingZerosLong,
        ("java/lang/System", "identityHashCode", "(Ljava/lang/Object;)I") => C::IdentityHash,
        ("java/lang/Long", "hashCode", "(J)I") => C::HashLong,
        ("java/lang/Double", "hashCode", "(D)I") => C::HashDouble,
        ("java/lang/Float", "hashCode", "(F)I") => C::HashFloat,
        ("com/google/common/primitives/Floats", "isFinite", "(F)Z") => C::IsFiniteFloat,
        ("com/google/common/primitives/Doubles", "isFinite", "(D)Z") => C::IsFiniteDouble,
        ("com/google/common/math/IntMath", "gcd", "(II)I") => C::Gcd,
        ("it/unimi/dsi/fastutil/HashCommon", "mix", "(I)I") => C::MixInt,
        ("it/unimi/dsi/fastutil/HashCommon", "mix", "(J)J") => C::MixLong,
        ("java/lang/Character", "isWhitespace", "(I)Z") => C::IsWhitespace,
        ("java/lang/Character", "isSpaceChar", "(I)Z") => C::IsSpaceChar,
        ("java/lang/Character", "isLetterOrDigit", "(C)Z" | "(I)Z") => C::IsLetterOrDigit,
        (_, "clamp", "(DDD)D") if math => C::ClampDouble,
        (_, "clamp", "(FFF)F") if math => C::ClampFloat,
        _ => return None,
    })
}

impl LibraryCall {
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        use Kind::{Double, Float, Int, Long};
        use LibraryCall as C;
        match self {
            C::Floor
            | C::Ceil
            | C::Rint
            | C::SignumDouble
            | C::NextUp
            | C::NextDown
            | C::ToRadians
            | C::ToDegrees
            | C::Fdlibm(_) => (&[Double], Double),
            C::Fdlibm2(_) | C::CopySignDouble => (&[Double, Double], Double),
            C::IdentityHash => (&[Kind::Ref], Int),
            C::CopySignFloat => (&[Float, Float], Float),
            C::NextAfterFloat => (&[Float, Double], Float),
            C::RoundDouble => (&[Double], Long),
            C::RoundFloat | C::FloatToRawIntBits | C::FloatToIntBits | C::HashFloat => {
                (&[Float], Int)
            }
            C::SignumFloat => (&[Float], Float),
            C::ToIntExact
            | C::SignumLong
            | C::BitCountLong
            | C::LeadingZerosLong
            | C::TrailingZerosLong
            | C::HashLong => (&[Long], Int),
            C::FloorModLongInt => (&[Long, Int], Int),
            C::FloorDivLongInt => (&[Long, Int], Long),
            C::ClampLong => (&[Long, Int, Int], Int),
            C::AddExactInt
            | C::SubtractExactInt
            | C::MultiplyExactInt
            | C::CompareInt
            | C::CompareUnsignedInt => (&[Int, Int], Int),
            C::Combine(_, Int) => (&[Int, Int], Int),
            C::Combine(..) => (&[Long, Long], Long),
            C::AddExactLong | C::SubtractExactLong | C::MultiplyExactLong => (&[Long, Long], Long),
            C::CompareLong | C::CompareUnsignedLong => (&[Long, Long], Int),
            C::IsNanDouble | C::IsInfiniteDouble | C::IsFiniteDouble | C::HashDouble => {
                (&[Double], Int)
            }
            C::IsNanFloat | C::IsInfiniteFloat | C::IsFiniteFloat => (&[Float], Int),
            C::DoubleToRawLongBits | C::DoubleToLongBits => (&[Double], Long),
            C::LongBitsToDouble => (&[Long], Double),
            C::IntBitsToFloat => (&[Int], Float),
            C::CompareDouble => (&[Double, Double], Int),
            C::CompareFloat => (&[Float, Float], Int),
            C::SignumInt
            | C::BitCountInt
            | C::LeadingZerosInt
            | C::HighestOneBitInt
            | C::TrailingZerosInt
            | C::MixInt
            | C::IsWhitespace
            | C::IsSpaceChar
            | C::IsLetterOrDigit => (&[Int], Int),
            C::MixLong => (&[Long], Long),
            C::ClampDouble => (&[Double, Double, Double], Double),
            C::ClampFloat => (&[Float, Float, Float], Float),
            C::Gcd => (&[Int, Int], Int),
        }
    }
}

fn boolean(b: &mut FunctionBuilder<'_>, condition: Value) -> Value {
    b.ins().uextend(types::I32, condition)
}

/// `-1`, `0` or `1` from two conditions.
fn three_way(b: &mut FunctionBuilder<'_>, less: Value, greater: Value) -> Value {
    let less = boolean(b, less);
    let greater = boolean(b, greater);
    b.ins().isub(greater, less)
}

/// Java's canonical NaN for `doubleToLongBits` and `floatToIntBits`.
fn canonical_bits(b: &mut FunctionBuilder<'_>, value: Value) -> Value {
    let wide = b.func.dfg.value_type(value) == types::F64;
    let (ty, nan) = if wide {
        (types::I64, 0x7ff8_0000_0000_0000_i64)
    } else {
        (types::I32, 0x7fc0_0000)
    };
    let raw = b.ins().bitcast(ty, MemFlagsData::new(), value);
    let canonical = b.ins().iconst(ty, nan);
    let is_nan = b.ins().fcmp(FloatCC::Unordered, value, value);
    b.ins().select(is_nan, canonical, raw)
}

/// Whether `value` lies in one of the inclusive `ranges`.
fn in_ranges(b: &mut FunctionBuilder<'_>, value: Value, ranges: &[(i64, i64)]) -> Value {
    let mut found = b.ins().iconst(types::I8, 0);
    for &(low, high) in ranges {
        let above = b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, value, low);
        let below = b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThanOrEqual, value, high);
        let inside = b.ins().band(above, below);
        found = b.ins().bor(found, inside);
    }
    boolean(b, found)
}

/// The Unicode space separators, `Zs`, then the line and paragraph separators.
const SPACE_SEPARATORS: [(i64, i64); 7] = [
    (0x20, 0x20),
    (0xa0, 0xa0),
    (0x1680, 0x1680),
    (0x2000, 0x200a),
    (0x2028, 0x2029),
    (0x202f, 0x202f),
    (0x205f, 0x205f),
];
const IDEOGRAPHIC_SPACE: (i64, i64) = (0x3000, 0x3000);

fn fail_if(b: &mut FunctionBuilder<'_>, condition: Value, status: Value, result: Kind, code: i64) {
    let fail = b.create_block();
    let next = b.create_block();
    b.ins().brif(condition, fail, &[], next, &[]);
    b.switch_to_block(fail);
    throw(b, status, result, code);
    b.switch_to_block(next);
}

/// Java's `Math.round`: `floor(x + 1/2)` computed exactly, saturating, NaN to zero.
fn round(b: &mut FunctionBuilder<'_>, value: Value, to: types::Type) -> Value {
    let floor = b.ins().floor(value);
    let fraction = b.ins().fsub(value, floor);
    let half = if b.func.dfg.value_type(value) == types::F64 {
        b.ins().f64const(Ieee64::with_float(0.5))
    } else {
        b.ins().f32const(Ieee32::with_float(0.5))
    };
    let one = if b.func.dfg.value_type(value) == types::F64 {
        b.ins().f64const(Ieee64::with_float(1.0))
    } else {
        b.ins().f32const(Ieee32::with_float(1.0))
    };
    let up = b.ins().fcmp(FloatCC::GreaterThanOrEqual, fraction, half);
    let raised = b.ins().fadd(floor, one);
    let rounded = b.ins().select(up, raised, floor);
    b.ins().fcvt_to_sint_sat(to, rounded)
}

impl Emitter<'_> {
    #[expect(clippy::too_many_lines)]
    pub(super) fn library_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: LibraryCall,
        arguments: &[Value],
        status: Value,
        result: Kind,
    ) -> Result<Value> {
        use LibraryCall as C;
        let flags = MemFlagsData::new;
        let x = arguments[0];
        Ok(match call {
            C::Floor => b.ins().floor(x),
            C::Ceil => b.ins().ceil(x),
            C::Rint => b.ins().nearest(x),
            C::RoundDouble => round(b, x, types::I64),
            C::RoundFloat => round(b, x, types::I32),
            C::IdentityHash => super::objects::identity_hash(b, x),
            C::CopySignDouble | C::CopySignFloat => b.ins().fcopysign(x, arguments[1]),
            C::SignumDouble | C::SignumFloat => {
                let one = if call == C::SignumDouble {
                    b.ins().f64const(Ieee64::with_float(1.0))
                } else {
                    b.ins().f32const(Ieee32::with_float(1.0))
                };
                let zero = if call == C::SignumDouble {
                    b.ins().f64const(Ieee64::with_float(0.0))
                } else {
                    b.ins().f32const(Ieee32::with_float(0.0))
                };
                // Zeros and NaN are returned as they are.
                let keep = b.ins().fcmp(FloatCC::UnorderedOrEqual, x, zero);
                let unit = b.ins().fcopysign(one, x);
                b.ins().select(keep, x, unit)
            }
            C::NextUp => {
                let bits = b.ins().bitcast(types::I64, flags(), x);
                let infinity = b.ins().f64const(Ieee64::with_float(f64::INFINITY));
                let zero = b.ins().f64const(Ieee64::with_float(0.0));
                let keep = b.ins().fcmp(FloatCC::UnorderedOrEqual, x, infinity);
                let is_zero = b.ins().fcmp(FloatCC::Equal, x, zero);
                let positive = b.ins().fcmp(FloatCC::GreaterThan, x, zero);
                let up = b.ins().iadd_imm_s(bits, 1);
                let down = b.ins().iadd_imm_s(bits, -1);
                let next = b.ins().select(positive, up, down);
                let next = b.ins().bitcast(types::F64, flags(), next);
                let smallest = b.ins().f64const(Ieee64::with_bits(1));
                let next = b.ins().select(is_zero, smallest, next);
                b.ins().select(keep, x, next)
            }
            // `Math.nextDown`: NaN and negative infinity stay, a zero gives `-Double.MIN_VALUE`.
            C::NextDown => {
                let bits = b.ins().bitcast(types::I64, flags(), x);
                let infinity = b.ins().f64const(Ieee64::with_float(f64::NEG_INFINITY));
                let zero = b.ins().f64const(Ieee64::with_float(0.0));
                let keep = b.ins().fcmp(FloatCC::UnorderedOrEqual, x, infinity);
                let is_zero = b.ins().fcmp(FloatCC::Equal, x, zero);
                let positive = b.ins().fcmp(FloatCC::GreaterThan, x, zero);
                let up = b.ins().iadd_imm_s(bits, 1);
                let down = b.ins().iadd_imm_s(bits, -1);
                let next = b.ins().select(positive, down, up);
                let next = b.ins().bitcast(types::F64, flags(), next);
                let smallest = b.ins().f64const(Ieee64::with_bits(0x8000_0000_0000_0001));
                let next = b.ins().select(is_zero, smallest, next);
                b.ins().select(keep, x, next)
            }
            C::ToIntExact => {
                let narrow = b.ins().ireduce(types::I32, x);
                let back = b.ins().sextend(types::I64, narrow);
                let overflow = b.ins().icmp(IntCC::NotEqual, back, x);
                fail_if(b, overflow, status, result, ARITHMETIC);
                narrow
            }
            C::FloorModLongInt | C::FloorDivLongInt => {
                let y = b.ins().sextend(types::I64, arguments[1]);
                let value =
                    super::floor_divide(b, status, result, x, y, call == C::FloorModLongInt);
                if call == C::FloorModLongInt {
                    b.ins().ireduce(types::I32, value)
                } else {
                    value
                }
            }
            C::ClampLong => {
                let (low, high) = (arguments[1], arguments[2]);
                let inverted = b.ins().icmp(IntCC::SignedGreaterThan, low, high);
                fail_if(b, inverted, status, result, ILLEGAL_ARGUMENT);
                let low = b.ins().sextend(types::I64, low);
                let high = b.ins().sextend(types::I64, high);
                let raised = b.ins().smax(x, low);
                let clamped = b.ins().smin(raised, high);
                b.ins().ireduce(types::I32, clamped)
            }
            C::AddExactInt
            | C::AddExactLong
            | C::SubtractExactInt
            | C::SubtractExactLong
            | C::MultiplyExactInt
            | C::MultiplyExactLong => {
                let y = arguments[1];
                let (value, overflow) = match call {
                    C::AddExactInt | C::AddExactLong => b.ins().sadd_overflow(x, y),
                    C::SubtractExactInt | C::SubtractExactLong => b.ins().ssub_overflow(x, y),
                    _ => b.ins().smul_overflow(x, y),
                };
                fail_if(b, overflow, status, result, ARITHMETIC);
                value
            }
            C::IsNanDouble | C::IsNanFloat => {
                let nan = b.ins().fcmp(FloatCC::Unordered, x, x);
                boolean(b, nan)
            }
            C::IsInfiniteDouble | C::IsInfiniteFloat | C::IsFiniteDouble | C::IsFiniteFloat => {
                let magnitude = b.ins().fabs(x);
                let infinity = if matches!(call, C::IsInfiniteDouble | C::IsFiniteDouble) {
                    b.ins().f64const(Ieee64::with_float(f64::INFINITY))
                } else {
                    b.ins().f32const(Ieee32::with_float(f32::INFINITY))
                };
                let condition = if matches!(call, C::IsInfiniteDouble | C::IsInfiniteFloat) {
                    FloatCC::Equal
                } else {
                    FloatCC::LessThan
                };
                let test = b.ins().fcmp(condition, magnitude, infinity);
                boolean(b, test)
            }
            C::DoubleToRawLongBits => b.ins().bitcast(types::I64, flags(), x),
            C::FloatToRawIntBits => b.ins().bitcast(types::I32, flags(), x),
            C::DoubleToLongBits | C::FloatToIntBits => canonical_bits(b, x),
            C::LongBitsToDouble => b.ins().bitcast(types::F64, flags(), x),
            C::IntBitsToFloat => b.ins().bitcast(types::F32, flags(), x),
            C::CompareDouble | C::CompareFloat => {
                let y = arguments[1];
                // Java's total order: by value, then -0.0 below 0.0 and NaN above everything.
                let less = b.ins().fcmp(FloatCC::LessThan, x, y);
                let greater = b.ins().fcmp(FloatCC::GreaterThan, x, y);
                let by_value = three_way(b, less, greater);
                let a = canonical_bits(b, x);
                let c = canonical_bits(b, y);
                let less_bits = b.ins().icmp(IntCC::SignedLessThan, a, c);
                let greater_bits = b.ins().icmp(IntCC::SignedGreaterThan, a, c);
                let by_bits = three_way(b, less_bits, greater_bits);
                let ordered = b.ins().bor(less, greater);
                b.ins().select(ordered, by_value, by_bits)
            }
            C::Combine(combine, _) => {
                let y = arguments[1];
                match combine {
                    Combine::Sum => b.ins().iadd(x, y),
                    Combine::Max => b.ins().smax(x, y),
                    Combine::Min => b.ins().smin(x, y),
                }
            }
            C::CompareInt | C::CompareLong => {
                let y = arguments[1];
                let less = b.ins().icmp(IntCC::SignedLessThan, x, y);
                let greater = b.ins().icmp(IntCC::SignedGreaterThan, x, y);
                three_way(b, less, greater)
            }
            C::CompareUnsignedInt | C::CompareUnsignedLong => {
                let y = arguments[1];
                let less = b.ins().icmp(IntCC::UnsignedLessThan, x, y);
                let greater = b.ins().icmp(IntCC::UnsignedGreaterThan, x, y);
                three_way(b, less, greater)
            }
            C::ToRadians => {
                let factor = b.ins().f64const(Ieee64::with_float(0.017_453_292_519_943_295));
                b.ins().fmul(x, factor)
            }
            C::ToDegrees => {
                let factor = b.ins().f64const(Ieee64::with_float(57.295_779_513_082_32));
                b.ins().fmul(x, factor)
            }
            C::SignumInt | C::SignumLong => {
                let less = b.ins().icmp_imm_s(IntCC::SignedLessThan, x, 0);
                let greater = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, x, 0);
                three_way(b, less, greater)
            }
            C::BitCountInt => b.ins().popcnt(x),
            C::LeadingZerosInt => b.ins().clz(x),
            // `i & (MIN_VALUE >>> numberOfLeadingZeros(i))`; both shifts take the count mod 32.
            C::HighestOneBitInt => {
                let zeros = b.ins().clz(x);
                let top = b.ins().iconst(types::I32, i64::from(i32::MIN));
                let bit = b.ins().ushr(top, zeros);
                b.ins().band(x, bit)
            }
            C::TrailingZerosInt => b.ins().ctz(x),
            C::BitCountLong | C::LeadingZerosLong | C::TrailingZerosLong => {
                let value = match call {
                    C::BitCountLong => b.ins().popcnt(x),
                    C::LeadingZerosLong => b.ins().clz(x),
                    _ => b.ins().ctz(x),
                };
                b.ins().ireduce(types::I32, value)
            }
            C::HashLong | C::HashDouble => {
                let bits = if call == C::HashDouble {
                    canonical_bits(b, x)
                } else {
                    x
                };
                let high = b.ins().ushr_imm_s(bits, 32);
                let mixed = b.ins().bxor(bits, high);
                b.ins().ireduce(types::I32, mixed)
            }
            C::HashFloat => canonical_bits(b, x),
            C::MixInt => {
                let h = b.ins().imul_imm_s(x, 0x9e37_79b9_u32 as i32 as i64);
                let high = b.ins().ushr_imm_u(h, 16);
                b.ins().bxor(h, high)
            }
            C::MixLong => {
                let h = b.ins().imul_imm_s(x, 0x9e37_79b9_7f4a_7c15_u64 as i64);
                let high = b.ins().ushr_imm_u(h, 32);
                let h = b.ins().bxor(h, high);
                let high = b.ins().ushr_imm_u(h, 16);
                b.ins().bxor(h, high)
            }
            // Java's whitespace: the separators but the no-break spaces, and the ASCII controls.
            C::IsWhitespace => in_ranges(
                b,
                x,
                &[
                    (0x09, 0x0d),
                    (0x1c, 0x20),
                    (0x1680, 0x1680),
                    (0x2000, 0x2006),
                    (0x2008, 0x200a),
                    (0x2028, 0x2029),
                    (0x205f, 0x205f),
                    IDEOGRAPHIC_SPACE,
                ],
            ),
            C::IsLetterOrDigit => {
                let mut signature = self.module.make_signature();
                signature
                    .params
                    .push(cranelift_codegen::ir::AbiParam::new(types::I32));
                signature
                    .returns
                    .push(cranelift_codegen::ir::AbiParam::new(types::I32));
                let routine = self.module.declare_function(
                    "pumpkin_is_letter_or_digit",
                    Linkage::Import,
                    &signature,
                )?;
                let routine = self.module.declare_func_in_func(routine, b.func);
                let call = b.ins().call(routine, &[x]);
                b.inst_results(call)[0]
            }
            C::IsSpaceChar => {
                let mut ranges = SPACE_SEPARATORS.to_vec();
                ranges.push(IDEOGRAPHIC_SPACE);
                in_ranges(b, x, &ranges)
            }
            C::ClampDouble | C::ClampFloat => {
                let (low, high) = (arguments[1], arguments[2]);
                // `IllegalArgumentException` for a NaN bound or `Double.compare(min, max) > 0`.
                let unordered = b.ins().fcmp(FloatCC::Unordered, low, high);
                let greater = b.ins().fcmp(FloatCC::GreaterThan, low, high);
                let equal = b.ins().fcmp(FloatCC::Equal, low, high);
                let ty = if call == C::ClampDouble {
                    types::I64
                } else {
                    types::I32
                };
                let low_bits = b.ins().bitcast(ty, flags(), low);
                let high_bits = b.ins().bitcast(ty, flags(), high);
                let zeros = b.ins().icmp(IntCC::SignedGreaterThan, low_bits, high_bits);
                let zeros = b.ins().band(equal, zeros);
                let invalid = b.ins().bor(unordered, greater);
                let invalid = b.ins().bor(invalid, zeros);
                fail_if(b, invalid, status, result, ILLEGAL_ARGUMENT);
                // `Math.min(max, Math.max(value, min))`: NaN wins and -0.0 is below 0.0.
                let raised = b.ins().fmax(x, low);
                b.ins().fmin(high, raised)
            }
            C::Gcd => {
                let y = arguments[1];
                let negative = b.ins().bor(x, y);
                let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, negative, 0);
                fail_if(b, negative, status, result, ILLEGAL_ARGUMENT);
                // Euclid's algorithm over non-negative values: `gcd(a, 0) = a`.
                let header = b.create_block();
                let step = b.create_block();
                let done = b.create_block();
                b.append_block_param(header, types::I32);
                b.append_block_param(header, types::I32);
                b.append_block_param(done, types::I32);
                b.ins().jump(header, &[x.into(), y.into()]);
                b.switch_to_block(header);
                let a = b.block_params(header)[0];
                let c = b.block_params(header)[1];
                b.ins().brif(c, step, &[], done, &[a.into()]);
                b.switch_to_block(step);
                let remainder = b.ins().urem(a, c);
                b.ins().jump(header, &[c.into(), remainder.into()]);
                b.switch_to_block(done);
                b.block_params(done)[0]
            }
            C::Fdlibm(name) => {
                let mut signature = self.module.make_signature();
                signature
                    .params
                    .push(cranelift_codegen::ir::AbiParam::new(types::F64));
                signature
                    .returns
                    .push(cranelift_codegen::ir::AbiParam::new(types::F64));
                let routine = self
                    .module
                    .declare_function(name, Linkage::Import, &signature)?;
                let routine = self.module.declare_func_in_func(routine, b.func);
                let call = b.ins().call(routine, &[x]);
                b.inst_results(call)[0]
            }
            C::Fdlibm2(name) => {
                let mut signature = self.module.make_signature();
                signature
                    .params
                    .extend([types::F64, types::F64].map(cranelift_codegen::ir::AbiParam::new));
                signature
                    .returns
                    .push(cranelift_codegen::ir::AbiParam::new(types::F64));
                let routine = self
                    .module
                    .declare_function(name, Linkage::Import, &signature)?;
                let routine = self.module.declare_func_in_func(routine, b.func);
                let call = b.ins().call(routine, &[x, arguments[1]]);
                b.inst_results(call)[0]
            }
            C::NextAfterFloat => {
                let mut signature = self.module.make_signature();
                signature
                    .params
                    .extend([types::F32, types::F64].map(cranelift_codegen::ir::AbiParam::new));
                signature
                    .returns
                    .push(cranelift_codegen::ir::AbiParam::new(types::F32));
                let routine = self.module.declare_function(
                    "pumpkin_next_after_float",
                    Linkage::Import,
                    &signature,
                )?;
                let routine = self.module.declare_func_in_func(routine, b.func);
                let call = b.ins().call(routine, &[x, arguments[1]]);
                b.inst_results(call)[0]
            }
        })
    }
}

/// `java.util.Random`, whose generator its specification fixes: `[id, seed, nextNextGaussian,
/// haveNextNextGaussian]`, run by the runtime's `pumpkin_random_op`.
pub(super) const RANDOM: &str = "java/util/Random";
pub(super) const RANDOM_BYTES: i32 = 32;

/// A `Random` method: the runtime's operation, its arguments and its result.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RandomCall {
    op: i64,
    pub(super) parameters: &'static [Kind],
    pub(super) result: Kind,
}

pub(super) fn random_call(member: &MemberRef<'_>, plain: &super::Plain) -> Option<RandomCall> {
    use Kind::{Double, Float, Int, Long, Void};
    // A subclass's call reaches `Random`'s method when the subclass does not override it.
    let class = member.class_name.as_ref();
    let inherited = class != RANDOM
        && plain.chain(class).any(|owner| owner == RANDOM)
        && plain
            .resolve(
                class,
                &member.name_and_type.name,
                &member.name_and_type.descriptor,
            )
            .is_none();
    if class != RANDOM && !inherited {
        return None;
    }
    let (op, parameters, result): (i64, &'static [Kind], Kind) = match (
        member.name_and_type.name.as_ref(),
        member.name_and_type.descriptor.as_ref(),
    ) {
        ("<init>" | "setSeed", "(J)V") => (0, &[Long], Void),
        ("<init>", "()V") => (1, &[], Void),
        ("nextInt", "()I") => (2, &[], Int),
        ("nextInt", "(I)I") => (3, &[Int], Int),
        ("nextInt", "(II)I") => (4, &[Int, Int], Int),
        ("nextLong", "()J") => (5, &[], Long),
        ("nextDouble", "()D") => (6, &[], Double),
        ("nextFloat", "()F") => (7, &[], Float),
        ("nextBoolean", "()Z") => (8, &[], Int),
        ("nextGaussian", "()D") => (9, &[], Double),
        _ => return None,
    };
    Some(RandomCall {
        op,
        parameters,
        result,
    })
}

impl Emitter<'_> {
    pub(super) fn random_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: RandomCall,
        stack: &mut Vec<Value>,
        status: Value,
        result: Kind,
    ) -> Result<()> {
        let arguments = stack.split_off(stack.len() - call.parameters.len());
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        let mut signature = self.module.make_signature();
        signature
            .params
            .extend((0..5).map(|_| cranelift_codegen::ir::AbiParam::new(types::I64)));
        signature
            .returns
            .push(cranelift_codegen::ir::AbiParam::new(types::I64));
        let routine =
            self.module
                .declare_function("pumpkin_random_op", Linkage::Import, &signature)?;
        let routine = self.module.declare_func_in_func(routine, b.func);
        let mut words = vec![b.ins().iconst(types::I64, call.op), this];
        for (&kind, &value) in call.parameters.iter().zip(&arguments) {
            words.push(if kind == Kind::Int {
                b.ins().sextend(types::I64, value)
            } else {
                value
            });
        }
        while words.len() < 4 {
            words.push(b.ins().iconst(types::I64, 0));
        }
        words.push(status);
        let found = b.ins().call(routine, &words);
        let word = b.inst_results(found)[0];
        super::propagate(b, status, result);
        let flags = MemFlagsData::new;
        match call.result {
            Kind::Void => {}
            Kind::Int => stack.push(b.ins().ireduce(types::I32, word)),
            Kind::Long | Kind::Ref => stack.push(word),
            Kind::Double => stack.push(b.ins().bitcast(types::F64, flags(), word)),
            Kind::Float => {
                let bits = b.ins().ireduce(types::I32, word);
                stack.push(b.ins().bitcast(types::F32, flags(), bits));
            }
        }
        Ok(())
    }
}

/// `java.util.Locale`: only its constants for English and the root locale, objects
/// `[id, index]` in module data, whose case mappings agree on ASCII.
pub(super) const LOCALE: &str = "java/util/Locale";
pub(super) const LOCALES: [&str; 4] = ["ROOT", "ENGLISH", "US", "UK"];
pub(super) const LOCALE_BYTES: i32 = 16;

pub(super) fn locale_constant(member: &MemberRef<'_>) -> Option<usize> {
    if member.class_name != LOCALE || member.name_and_type.descriptor != "Ljava/util/Locale;" {
        return None;
    }
    LOCALES
        .iter()
        .position(|name| *name == member.name_and_type.name.as_ref())
}
