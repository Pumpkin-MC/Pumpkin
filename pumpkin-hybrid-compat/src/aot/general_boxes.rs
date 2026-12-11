//! The boxes of `java.lang`. A box is an immutable object with its value after the class id.
//! `valueOf` returns the JDK's cached object for the values it caches (-128 to 127, `char` 0
//! to 127 and both `Boolean`s), which are module data, so `==` on them behaves as in Java.

use super::{Emitter, Kind, MemberRef, OBJECT_HEADER, Value};
use crate::Result;
use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData,
    condcodes::{FloatCC, IntCC},
    types,
};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{DataDescription, DataId, Linkage, Module};

pub(super) const BOX_BYTES: i32 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum BoxType {
    Boolean,
    Byte,
    Short,
    Character,
    Integer,
    Long,
    Float,
    Double,
}

pub(super) const BOXES: [BoxType; 8] = [
    BoxType::Boolean,
    BoxType::Byte,
    BoxType::Short,
    BoxType::Character,
    BoxType::Integer,
    BoxType::Long,
    BoxType::Float,
    BoxType::Double,
];

impl BoxType {
    pub(super) const fn class(self) -> &'static str {
        match self {
            Self::Boolean => "java/lang/Boolean",
            Self::Byte => "java/lang/Byte",
            Self::Short => "java/lang/Short",
            Self::Character => "java/lang/Character",
            Self::Integer => "java/lang/Integer",
            Self::Long => "java/lang/Long",
            Self::Float => "java/lang/Float",
            Self::Double => "java/lang/Double",
        }
    }

    fn of(class: &str) -> Option<Self> {
        BOXES.into_iter().find(|kind| kind.class() == class)
    }

    const fn descriptor(self) -> char {
        match self {
            Self::Boolean => 'Z',
            Self::Byte => 'B',
            Self::Short => 'S',
            Self::Character => 'C',
            Self::Integer => 'I',
            Self::Long => 'J',
            Self::Float => 'F',
            Self::Double => 'D',
        }
    }

    pub(super) const fn kind(self) -> Kind {
        match self {
            Self::Long => Kind::Long,
            Self::Float => Kind::Float,
            Self::Double => Kind::Double,
            _ => Kind::Int,
        }
    }

    /// The values `valueOf` returns from the JDK's cache.
    const fn cached(self) -> Option<(i64, i64)> {
        match self {
            Self::Boolean => Some((0, 1)),
            Self::Byte | Self::Short | Self::Integer | Self::Long => Some((-128, 127)),
            Self::Character => Some((0, 127)),
            Self::Float | Self::Double => None,
        }
    }

    const fn numeric(self) -> bool {
        !matches!(self, Self::Boolean | Self::Character)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BoxCall {
    ValueOf(BoxType),
    /// `xValue()` of a box, to the primitive `x`.
    Unbox(BoxType, BoxType),
    Equals(BoxType),
    HashCode(BoxType),
    StaticHashCode(BoxType),
    /// `Number`'s `xValue()`, on whichever numeric box the object is; any other `Number`
    /// reports `UNSUPPORTED`.
    NumberValue(BoxType),
}

impl BoxCall {
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::ValueOf(kind) => (
                match kind.kind() {
                    Kind::Long => &[Kind::Long],
                    Kind::Float => &[Kind::Float],
                    Kind::Double => &[Kind::Double],
                    _ => &[Kind::Int],
                },
                Kind::Ref,
            ),
            Self::Unbox(_, to) | Self::NumberValue(to) => (&[Kind::Ref], to.kind()),
            Self::Equals(_) => (&[Kind::Ref, Kind::Ref], Kind::Int),
            Self::HashCode(_) => (&[Kind::Ref], Kind::Int),
            Self::StaticHashCode(kind) => (
                match kind.kind() {
                    Kind::Long => &[Kind::Long],
                    Kind::Float => &[Kind::Float],
                    Kind::Double => &[Kind::Double],
                    _ => &[Kind::Int],
                },
                Kind::Int,
            ),
        }
    }
}

/// `valueOf` through `invokestatic`; the other methods through `invokevirtual` on the box.
pub(super) fn box_call(member: &MemberRef<'_>, virtual_call: bool) -> Option<BoxCall> {
    if virtual_call && member.class_name == "java/lang/Number" {
        let to = match member.name_and_type.name.as_ref() {
            "byteValue" => BoxType::Byte,
            "shortValue" => BoxType::Short,
            "intValue" => BoxType::Integer,
            "longValue" => BoxType::Long,
            "floatValue" => BoxType::Float,
            "doubleValue" => BoxType::Double,
            _ => return None,
        };
        return (member.name_and_type.descriptor == format!("(){}", to.descriptor()))
            .then_some(BoxCall::NumberValue(to));
    }
    let kind = BoxType::of(member.class_name.as_ref())?;
    let name = member.name_and_type.name.as_ref();
    let descriptor = member.name_and_type.descriptor.as_ref();
    if !virtual_call {
        let value_desc = format!("({})L{};", kind.descriptor(), kind.class());
        if name == "valueOf" && descriptor == value_desc {
            return Some(BoxCall::ValueOf(kind));
        }
        let hash_desc = format!("({})I", kind.descriptor());
        if name == "hashCode" && descriptor == hash_desc {
            return Some(BoxCall::StaticHashCode(kind));
        }
        return None;
    }
    match (name, descriptor) {
        ("equals", "(Ljava/lang/Object;)Z") => return Some(BoxCall::Equals(kind)),
        ("hashCode", "()I") => return Some(BoxCall::HashCode(kind)),
        _ => {}
    }
    let to = match name {
        "booleanValue" => BoxType::Boolean,
        "charValue" => BoxType::Character,
        "byteValue" => BoxType::Byte,
        "shortValue" => BoxType::Short,
        "intValue" => BoxType::Integer,
        "longValue" => BoxType::Long,
        "floatValue" => BoxType::Float,
        "doubleValue" => BoxType::Double,
        _ => return None,
    };
    // `Number`'s conversions on the numeric boxes; each other box only to its own type.
    let allowed = if kind.numeric() {
        to.numeric()
    } else {
        to == kind
    };
    (allowed && descriptor == format!("(){}", to.descriptor())).then_some(BoxCall::Unbox(kind, to))
}

/// `Boolean.TRUE` and `Boolean.FALSE`.
pub(super) fn constant(member: &MemberRef<'_>) -> Option<bool> {
    if member.class_name != "java/lang/Boolean"
        || member.name_and_type.descriptor != "Ljava/lang/Boolean;"
    {
        return None;
    }
    match member.name_and_type.name.as_ref() {
        "TRUE" => Some(true),
        "FALSE" => Some(false),
        _ => None,
    }
}

/// Java's primitive conversion of a box's value to another primitive.
fn convert(b: &mut FunctionBuilder<'_>, value: Value, from: BoxType, to: BoxType) -> Value {
    let narrow = |b: &mut FunctionBuilder<'_>, value: Value, to: BoxType| match to {
        BoxType::Byte => {
            let small = b.ins().ireduce(types::I8, value);
            b.ins().sextend(types::I32, small)
        }
        BoxType::Short => {
            let small = b.ins().ireduce(types::I16, value);
            b.ins().sextend(types::I32, small)
        }
        _ => value,
    };
    let source = from.kind();
    let target = to.kind();
    let converted = match (source, target) {
        (a, c) if a == c => value,
        (Kind::Int, Kind::Long) => b.ins().sextend(types::I64, value),
        (Kind::Long, Kind::Int) => b.ins().ireduce(types::I32, value),
        (Kind::Int | Kind::Long, Kind::Float | Kind::Double) => {
            b.ins().fcvt_from_sint(target.ty(), value)
        }
        (Kind::Float | Kind::Double, Kind::Int | Kind::Long) => {
            b.ins().fcvt_to_sint_sat(target.ty(), value)
        }
        (Kind::Float, Kind::Double) => b.ins().fpromote(types::F64, value),
        (Kind::Double, Kind::Float) => b.ins().fdemote(types::F32, value),
        _ => value,
    };
    narrow(b, converted, to)
}

/// `floatToIntBits` and `doubleToLongBits`: one NaN.
fn canonical(b: &mut FunctionBuilder<'_>, value: Value, kind: BoxType) -> Value {
    let (ty, nan) = if kind == BoxType::Double {
        (types::I64, 0x7ff8_0000_0000_0000_i64)
    } else {
        (types::I32, 0x7fc0_0000)
    };
    let raw = b.ins().bitcast(ty, MemFlagsData::new(), value);
    let canonical = b.ins().iconst(ty, nan);
    let is_nan = b.ins().fcmp(FloatCC::Unordered, value, value);
    b.ins().select(is_nan, canonical, raw)
}

impl Emitter<'_> {
    /// The cached boxes of `kind`, from the smallest cached value up.
    fn box_cache(&mut self, kind: BoxType) -> Result<DataId> {
        if let Some(&data) = self.box_caches.get(&kind) {
            return Ok(data);
        }
        let (low, high) = kind.cached().ok_or("sin caché")?;
        let data = self.module.declare_data(
            &format!("pumpkin_aot_box_{}", kind.descriptor()),
            // The server hands out these boxes too, as a block state's `getValue` does.
            Linkage::Export,
            true,
            false,
        )?;
        let id = self.box_ids[&kind];
        let mut bytes = Vec::new();
        for value in low..=high {
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        let mut description = DataDescription::new();
        description.define(bytes.into_boxed_slice());
        self.module.define_data(data, &description)?;
        self.box_caches.insert(kind, data);
        Ok(data)
    }

    /// The cached `Boolean` for `value`.
    pub(super) fn boolean_box(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        value: bool,
    ) -> Result<Value> {
        let data = self.box_cache(BoxType::Boolean)?;
        let global = self.module.declare_data_in_func(data, b.func);
        let base = b.ins().symbol_value(types::I64, global);
        Ok(b.ins()
            .iadd_imm_s(base, i64::from(value) * i64::from(BOX_BYTES)))
    }

    pub(super) fn box_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: BoxCall,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let flags = MemFlagsData::new;
        let value = match call {
            BoxCall::ValueOf(kind) => {
                let value = stack.pop().ok_or("pila vacía")?;
                let id = self.box_ids[&kind];
                let Some((low, high)) = kind.cached() else {
                    let size = b.ins().iconst(types::I64, i64::from(BOX_BYTES));
                    let object = super::allocate(b, arena, status, result, size);
                    let id = b.ins().iconst(types::I64, id);
                    b.ins().store(flags(), id, object, 0);
                    b.ins().store(flags(), value, object, OBJECT_HEADER);
                    stack.push(object);
                    return Ok(());
                };
                let data = self.box_cache(kind)?;
                let global = self.module.declare_data_in_func(data, b.func);
                let wide = if kind == BoxType::Long {
                    value
                } else {
                    b.ins().sextend(types::I64, value)
                };
                let from_low = b.ins().iadd_imm_s(wide, -low);
                let inside =
                    b.ins()
                        .icmp_imm_s(IntCC::UnsignedLessThanOrEqual, from_low, high - low);
                let cached = b.create_block();
                let fresh = b.create_block();
                let joined = b.create_block();
                let object = b.append_block_param(joined, types::I64);
                b.ins().brif(inside, cached, &[], fresh, &[]);
                b.switch_to_block(cached);
                let base = b.ins().symbol_value(types::I64, global);
                let offset = b.ins().imul_imm_s(from_low, i64::from(BOX_BYTES));
                let found = b.ins().iadd(base, offset);
                b.ins().jump(joined, &[found.into()]);
                b.switch_to_block(fresh);
                let size = b.ins().iconst(types::I64, i64::from(BOX_BYTES));
                let made = super::allocate(b, arena, status, result, size);
                let id = b.ins().iconst(types::I64, id);
                b.ins().store(flags(), id, made, 0);
                b.ins().store(flags(), value, made, OBJECT_HEADER);
                b.ins().jump(joined, &[made.into()]);
                b.switch_to_block(joined);
                object
            }
            BoxCall::Unbox(kind, to) => {
                let this = stack.pop().ok_or("pila vacía")?;
                super::null_check(b, status, result, this);
                let value = b.ins().load(kind.kind().ty(), flags(), this, OBJECT_HEADER);
                convert(b, value, kind, to)
            }
            BoxCall::NumberValue(to) => {
                let this = stack.pop().ok_or("pila vacía")?;
                super::null_check(b, status, result, this);
                let id = b.ins().load(types::I64, flags(), this, 0);
                let done = b.create_block();
                b.append_block_param(done, to.kind().ty());
                for kind in BOXES.into_iter().filter(|kind| kind.numeric()) {
                    let here = b.create_block();
                    let next = b.create_block();
                    let same = b.ins().icmp_imm_s(IntCC::Equal, id, self.box_ids[&kind]);
                    b.ins().brif(same, here, &[], next, &[]);
                    b.switch_to_block(here);
                    let value = b.ins().load(kind.kind().ty(), flags(), this, OBJECT_HEADER);
                    let value = convert(b, value, kind, to);
                    b.ins().jump(done, &[value.into()]);
                    b.switch_to_block(next);
                }
                super::refuse(b, status, result);
                let zero = super::zero(b, to.kind());
                b.ins().jump(done, &[zero.into()]);
                b.switch_to_block(done);
                b.block_params(done)[0]
            }
            BoxCall::HashCode(kind) => {
                let this = stack.pop().ok_or("pila vacía")?;
                super::null_check(b, status, result, this);
                box_hash(b, kind, this)
            }
            BoxCall::StaticHashCode(kind) => {
                let value = stack.pop().ok_or("pila vacía")?;
                primitive_hash(b, kind, value)
            }
            BoxCall::Equals(kind) => {
                let other = stack.pop().ok_or("pila vacía")?;
                let this = stack.pop().ok_or("pila vacía")?;
                super::null_check(b, status, result, this);
                box_equals(b, kind, this, other, self.box_ids[&kind])
            }
        };
        stack.push(value);
        Ok(())
    }
}

/// `hashCode` of a primitive `value` of `kind`.
pub(super) fn primitive_hash(b: &mut FunctionBuilder<'_>, kind: BoxType, value: Value) -> Value {
    match kind {
        BoxType::Boolean => {
            let truth = b.ins().iconst(types::I32, 1231);
            let falsity = b.ins().iconst(types::I32, 1237);
            b.ins().select(value, truth, falsity)
        }
        BoxType::Float => canonical(b, value, kind),
        BoxType::Long | BoxType::Double => {
            let bits = if kind == BoxType::Double {
                canonical(b, value, kind)
            } else {
                value
            };
            let high = b.ins().ushr_imm_s(bits, 32);
            let mixed = b.ins().bxor(bits, high);
            b.ins().ireduce(types::I32, mixed)
        }
        _ => value,
    }
}

/// `hashCode` of a box of `kind`.
pub(super) fn box_hash(b: &mut FunctionBuilder<'_>, kind: BoxType, this: Value) -> Value {
    let value = b
        .ins()
        .load(kind.kind().ty(), MemFlagsData::new(), this, OBJECT_HEADER);
    primitive_hash(b, kind, value)
}

/// `equals` of a box of `kind`, whose class id is `id`, with any other object.
pub(super) fn box_equals(
    b: &mut FunctionBuilder<'_>,
    kind: BoxType,
    this: Value,
    other: Value,
    id: i64,
) -> Value {
    let flags = MemFlagsData::new;
    let present = b.create_block();
    let joined = b.create_block();
    let equal = b.append_block_param(joined, types::I32);
    let zero = b.ins().iconst(types::I32, 0);
    b.ins().brif(other, present, &[], joined, &[zero.into()]);
    b.switch_to_block(present);
    let class = b.ins().load(types::I64, flags(), other, 0);
    let same_class = b.ins().icmp_imm_s(IntCC::Equal, class, id);
    let compare = b.create_block();
    b.ins()
        .brif(same_class, compare, &[], joined, &[zero.into()]);
    b.switch_to_block(compare);
    let ty = kind.kind().ty();
    let mine = b.ins().load(ty, flags(), this, OBJECT_HEADER);
    let theirs = b.ins().load(ty, flags(), other, OBJECT_HEADER);
    // `Float` and `Double` compare their bits: NaN equals NaN, 0.0 is not -0.0.
    let (mine, theirs) = if matches!(kind, BoxType::Float | BoxType::Double) {
        (canonical(b, mine, kind), canonical(b, theirs, kind))
    } else {
        (mine, theirs)
    };
    let same = b.ins().icmp(IntCC::Equal, mine, theirs);
    let same = b.ins().uextend(types::I32, same);
    b.ins().jump(joined, &[same.into()]);
    b.switch_to_block(joined);
    equal
}
