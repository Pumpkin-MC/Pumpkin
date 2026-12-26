//! `java.lang.String` in the general frontend. A string is an object of a reserved class id
//! whose one field points at a `char[]` of UTF-16 units. Literals are module data, one per
//! distinct text, so equal literals are the same reference as Java interns them.

use super::{ARRAY_HEADER, Element, Emitter, Kind, OBJECT_HEADER, Value, throw};
use crate::Result;
use cafebabe::{
    ClassFile,
    bytecode::Opcode,
    constant_pool::{BootstrapArgument, LiteralConstant, MemberRef, ReferenceKind},
};
use cranelift_codegen::ir::{
    AbiParam, InstBuilder, MemFlagsData, UserFuncName, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::{DataDescription, DataId, FuncId, Linkage, Module};
use std::collections::HashMap;

pub(super) const STRING: &str = "java/lang/String";
/// The longest `Double.toString`, `-2.2250738585072014E-308`, fits with room to spare.
const DECIMAL_UNITS: i64 = 32;
/// `StringIndexOutOfBoundsException`.
pub(super) const STRING_INDEX: i64 = 8;
const STRING_BYTES: i32 = 16;

#[derive(Clone, Copy)]
pub(super) enum StringCall {
    Length,
    IsEmpty,
    CharAt,
    HashCode,
    Equals,
    ToString,
    /// A method of the runtime's `pumpkin_string_op`, by its operation number.
    Runtime(u8),
}

/// The runtime's string methods: name, descriptor, arguments and result, in operation order.
const RUNTIME: [(&str, &str, &[Kind], Kind); 39] = [
    (
        "startsWith",
        "(Ljava/lang/String;)Z",
        &[Kind::Ref],
        Kind::Int,
    ),
    (
        "startsWith",
        "(Ljava/lang/String;I)Z",
        &[Kind::Ref, Kind::Int],
        Kind::Int,
    ),
    ("endsWith", "(Ljava/lang/String;)Z", &[Kind::Ref], Kind::Int),
    ("indexOf", "(Ljava/lang/String;)I", &[Kind::Ref], Kind::Int),
    (
        "indexOf",
        "(Ljava/lang/String;I)I",
        &[Kind::Ref, Kind::Int],
        Kind::Int,
    ),
    (
        "lastIndexOf",
        "(Ljava/lang/String;)I",
        &[Kind::Ref],
        Kind::Int,
    ),
    (
        "contains",
        "(Ljava/lang/CharSequence;)Z",
        &[Kind::Ref],
        Kind::Int,
    ),
    (
        "compareTo",
        "(Ljava/lang/String;)I",
        &[Kind::Ref],
        Kind::Int,
    ),
    (
        "equalsIgnoreCase",
        "(Ljava/lang/String;)Z",
        &[Kind::Ref],
        Kind::Int,
    ),
    ("indexOf", "(I)I", &[Kind::Int], Kind::Int),
    ("indexOf", "(II)I", &[Kind::Int, Kind::Int], Kind::Int),
    ("lastIndexOf", "(I)I", &[Kind::Int], Kind::Int),
    ("isBlank", "()Z", &[], Kind::Int),
    (
        "substring",
        "(I)Ljava/lang/String;",
        &[Kind::Int],
        Kind::Ref,
    ),
    (
        "substring",
        "(II)Ljava/lang/String;",
        &[Kind::Int, Kind::Int],
        Kind::Ref,
    ),
    ("trim", "()Ljava/lang/String;", &[], Kind::Ref),
    ("strip", "()Ljava/lang/String;", &[], Kind::Ref),
    ("toLowerCase", "()Ljava/lang/String;", &[], Kind::Ref),
    (
        "concat",
        "(Ljava/lang/String;)Ljava/lang/String;",
        &[Kind::Ref],
        Kind::Ref,
    ),
    ("toUpperCase", "()Ljava/lang/String;", &[], Kind::Ref),
    (
        "replace",
        "(CC)Ljava/lang/String;",
        &[Kind::Int, Kind::Int],
        Kind::Ref,
    ),
    ("repeat", "(I)Ljava/lang/String;", &[Kind::Int], Kind::Ref),
    ("toCharArray", "()[C", &[], Kind::Ref),
    (
        "toLowerCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        &[Kind::Ref],
        Kind::Ref,
    ),
    (
        "toUpperCase",
        "(Ljava/util/Locale;)Ljava/lang/String;",
        &[Kind::Ref],
        Kind::Ref,
    ),
    // Only a literal regex (no metacharacter but escaped ones); any other reports `UNSUPPORTED`.
    (
        "split",
        "(Ljava/lang/String;)[Ljava/lang/String;",
        &[Kind::Ref],
        Kind::Ref,
    ),
    // The static methods below take their string as `this`: see `static_runtime`.
    ("parseBoolean", "(Ljava/lang/String;)Z", &[], Kind::Int),
    // Only `%s` of strings, `%%` and `%n`; any other conversion reports `UNSUPPORTED`.
    (
        "format",
        "(Ljava/lang/String;[Ljava/lang/Object;)Ljava/lang/String;",
        &[Kind::Ref],
        Kind::Ref,
    ),
    ("parseInt", "(Ljava/lang/String;)I", &[], Kind::Int),
    ("parseDouble", "(Ljava/lang/String;)D", &[], Kind::Double),
    // As `split(String)`, with the JDK's limit.
    (
        "split",
        "(Ljava/lang/String;I)[Ljava/lang/String;",
        &[Kind::Ref, Kind::Int],
        Kind::Ref,
    ),
    // Strings only as the `CharSequence`s; any other reports `UNSUPPORTED`.
    (
        "replace",
        "(Ljava/lang/CharSequence;Ljava/lang/CharSequence;)Ljava/lang/String;",
        &[Kind::Ref, Kind::Ref],
        Kind::Ref,
    ),
    // `Pattern.compile`, with the regex as `this`: a `Pattern` that keeps it, when the runtime
    // is sure Java compiles it; any other reports `UNSUPPORTED`.
    ("compile", "(Ljava/lang/String;)Ljava/util/regex/Pattern;", &[], Kind::Ref),
    ("compile", "(Ljava/lang/String;I)Ljava/util/regex/Pattern;", &[Kind::Int], Kind::Ref),
    // `Integer.parseInt` with a radix, the string as `this`.
    ("parseInt", "(Ljava/lang/String;I)I", &[Kind::Int], Kind::Int),
    // `Float.parseFloat`, rounded to a float directly, the string as `this`.
    ("parseFloat", "(Ljava/lang/String;)F", &[], Kind::Float),
    // Op 36-38: `lastIndexOf(String, int)`, `lastIndexOf(int, int)`, `compareToIgnoreCase(String)`.
    (
        "lastIndexOf",
        "(Ljava/lang/String;I)I",
        &[Kind::Ref, Kind::Int],
        Kind::Int,
    ),
    ("lastIndexOf", "(II)I", &[Kind::Int, Kind::Int], Kind::Int),
    (
        "compareToIgnoreCase",
        "(Ljava/lang/String;)I",
        &[Kind::Ref],
        Kind::Int,
    ),
];

/// `java.util.regex.Pattern`, which only `Pattern.compile` makes.
pub(super) const PATTERN: &str = "java/util/regex/Pattern";
/// Its id, its regex and its flags.
pub(super) const PATTERN_BYTES: i32 = 24;

/// `Boolean.parseBoolean` and `String.format`, run as the runtime's string operations with
/// their first argument as the string; `parseBoolean` takes `null`.
pub(super) fn static_runtime(member: &MemberRef<'_>) -> Option<(u8, bool)> {
    let name = member.name_and_type.name.as_ref();
    let descriptor = member.name_and_type.descriptor.as_ref();
    let at = |name: &str| {
        RUNTIME
            .iter()
            .position(|entry| entry.0 == name && entry.1 == descriptor)
    };
    match (member.class_name.as_ref(), name) {
        ("java/lang/Boolean", "parseBoolean") | ("java/lang/Integer", "parseInt") => {
            Some((at(name)? as u8, true))
        }
        ("java/lang/Double", "parseDouble") | ("java/lang/Float", "parseFloat") => {
            Some((at(name)? as u8, false))
        }
        (PATTERN, "compile") => Some((at(name)? as u8, false)),
        (STRING, "format") => Some((at(name)? as u8, false)),
        _ => None,
    }
}

impl StringCall {
    /// Arguments after the receiver, and the result.
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::Length | Self::IsEmpty | Self::HashCode => (&[], Kind::Int),
            Self::CharAt => (&[Kind::Int], Kind::Int),
            Self::Equals => (&[Kind::Ref], Kind::Int),
            Self::ToString => (&[], Kind::Ref),
            Self::Runtime(op) => (RUNTIME[op as usize].2, RUNTIME[op as usize].3),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum CharSequenceCall {
    Length,
    IsEmpty,
    CharAt,
    SubSequence,
    ToString,
}

impl CharSequenceCall {
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::Length | Self::IsEmpty => (&[], Kind::Int),
            Self::CharAt => (&[Kind::Int], Kind::Int),
            Self::SubSequence => (&[Kind::Int, Kind::Int], Kind::Ref),
            Self::ToString => (&[], Kind::Ref),
        }
    }

    fn as_string_and_builder(self) -> (StringCall, BuilderCall) {
        match self {
            Self::Length => (StringCall::Length, BuilderCall::Length),
            Self::IsEmpty => (StringCall::IsEmpty, BuilderCall::IsEmpty),
            Self::CharAt => (StringCall::CharAt, BuilderCall::CharAt),
            Self::SubSequence => (
                StringCall::Runtime(
                    RUNTIME
                        .iter()
                        .position(|entry| {
                            entry.0 == "substring" && entry.1 == "(II)Ljava/lang/String;"
                        })
                        .expect("substring") as u8,
                ),
                BuilderCall::SubSequence,
            ),
            Self::ToString => (StringCall::ToString, BuilderCall::ToString),
        }
    }
}

pub(super) fn char_sequence_call(member: &MemberRef<'_>) -> Option<CharSequenceCall> {
    if member.class_name != "java/lang/CharSequence" {
        return None;
    }
    Some(
        match (
            member.name_and_type.name.as_ref(),
            member.name_and_type.descriptor.as_ref(),
        ) {
            ("length", "()I") => CharSequenceCall::Length,
            ("isEmpty", "()Z") => CharSequenceCall::IsEmpty,
            ("charAt", "(I)C") => CharSequenceCall::CharAt,
            ("subSequence", "(II)Ljava/lang/CharSequence;") => CharSequenceCall::SubSequence,
            ("toString", "()Ljava/lang/String;") => CharSequenceCall::ToString,
            _ => return None,
        },
    )
}

pub(super) fn string_call(member: &MemberRef<'_>) -> Option<StringCall> {
    if member.class_name != STRING {
        return None;
    }
    Some(
        match (
            member.name_and_type.name.as_ref(),
            member.name_and_type.descriptor.as_ref(),
        ) {
            ("length", "()I") => StringCall::Length,
            ("isEmpty", "()Z") => StringCall::IsEmpty,
            ("charAt", "(I)C") => StringCall::CharAt,
            ("hashCode", "()I") => StringCall::HashCode,
            ("equals", "(Ljava/lang/Object;)Z") => StringCall::Equals,
            ("toString", "()Ljava/lang/String;") => StringCall::ToString,
            ("subSequence", "(II)Ljava/lang/CharSequence;") => StringCall::Runtime(
                RUNTIME
                    .iter()
                    .position(|entry| entry.0 == "substring" && entry.1 == "(II)Ljava/lang/String;")?
                    as u8,
            ),
            (name, descriptor) => StringCall::Runtime(
                RUNTIME
                    .iter()
                    .position(|entry| entry.0 == name && entry.1 == descriptor)?
                    as u8,
            ),
        },
    )
}

/// A piece of a `StringConcatFactory.makeConcatWithConstants` recipe.
#[derive(Clone)]
pub(super) enum Piece {
    Text(Vec<u16>),
    /// `int`, `short` and `byte` arguments.
    Int,
    Long,
    Char,
    Boolean,
    Str,
    /// `Float.toString` and `Double.toString`, from the module's C routine.
    Float,
    Double,
    /// Any other reference: `String.valueOf(object)`, so `null` or its `toString`.
    Object,
}

impl Piece {
    pub(super) const fn kind(&self) -> Option<Kind> {
        match self {
            Self::Text(_) => None,
            Self::Int | Self::Char | Self::Boolean => Some(Kind::Int),
            Self::Long => Some(Kind::Long),
            Self::Str => Some(Kind::Ref),
            Self::Float => Some(Kind::Float),
            Self::Double => Some(Kind::Double),
            Self::Object => Some(Kind::Ref),
        }
    }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Concatenations of strings, integers, `char` and `boolean`: other arguments would need
/// `toString` or the floating-point formatting.
pub(super) fn concat_sites(parsed: &[ClassFile<'_>]) -> HashMap<(String, u16, String), Vec<Piece>> {
    use cafebabe::attributes::AttributeData;
    let mut sites = HashMap::new();
    for class in parsed {
        let Some(entries) = class
            .attributes
            .iter()
            .find_map(|attribute| match &attribute.data {
                AttributeData::BootstrapMethods(entries) => Some(entries),
                _ => None,
            })
        else {
            continue;
        };
        for method in &class.methods {
            let Ok(body) = super::unique_code_body(method) else {
                continue;
            };
            let Some(code) = body.bytecode.as_ref() else {
                continue;
            };
            for (_, opcode) in &code.opcodes {
                let Opcode::Invokedynamic(call) = opcode else {
                    continue;
                };
                let at = (
                    class.this_class.to_string(),
                    call.attr_index,
                    call.name_and_type.descriptor.to_string(),
                );
                if sites.contains_key(&at) {
                    continue;
                }
                let Some(entry) = entries.get(usize::from(call.attr_index)) else {
                    continue;
                };
                if entry.method.class_name != "java/lang/invoke/StringConcatFactory"
                    || entry.method.member_ref.name != "makeConcatWithConstants"
                    || !matches!(entry.method.kind, ReferenceKind::InvokeStatic)
                {
                    continue;
                }
                if let Some(pieces) = recipe(&call.name_and_type.descriptor, &entry.arguments) {
                    sites.insert(at, pieces);
                }
            }
        }
    }
    sites
}

fn recipe(descriptor: &str, arguments: &[BootstrapArgument<'_>]) -> Option<Vec<Piece>> {
    let (parameters, result) = descriptor.strip_prefix('(')?.split_once(')')?;
    if result != "Ljava/lang/String;" {
        return None;
    }
    let mut kinds = Vec::new();
    let mut rest = parameters;
    while let Some(first) = rest.chars().next() {
        let (piece, length) = match first {
            'I' | 'S' | 'B' => (Piece::Int, 1),
            'J' => (Piece::Long, 1),
            'F' => (Piece::Float, 1),
            'D' => (Piece::Double, 1),
            'C' => (Piece::Char, 1),
            'Z' => (Piece::Boolean, 1),
            _ if rest.starts_with("Ljava/lang/String;") => (Piece::Str, 18),
            'L' => (Piece::Object, rest.find(';')? + 1),
            '[' => {
                let element = rest.trim_start_matches('[');
                let dimensions = rest.len() - element.len();
                let length = if element.starts_with('L') {
                    element.find(';')? + 1
                } else {
                    1
                };
                (Piece::Object, dimensions + length)
            }
            _ => return None,
        };
        kinds.push(piece);
        rest = &rest[length..];
    }
    let [
        BootstrapArgument::LiteralConstant(LiteralConstant::String(recipe)),
        constants @ ..,
    ] = arguments
    else {
        return None;
    };
    let mut kinds = kinds.into_iter();
    let mut constants = constants.iter();
    let mut pieces = Vec::new();
    let mut text = String::new();
    for unit in recipe.chars() {
        match unit {
            '\u{1}' | '\u{2}' => {
                if !text.is_empty() {
                    pieces.push(Piece::Text(utf16(&std::mem::take(&mut text))));
                }
                if unit == '\u{1}' {
                    pieces.push(kinds.next()?);
                } else {
                    let constant = match constants.next()? {
                        BootstrapArgument::LiteralConstant(LiteralConstant::String(value)) => {
                            value.to_string()
                        }
                        BootstrapArgument::LiteralConstant(LiteralConstant::Integer(value)) => {
                            value.to_string()
                        }
                        BootstrapArgument::LiteralConstant(LiteralConstant::Long(value)) => {
                            value.to_string()
                        }
                        _ => return None,
                    };
                    pieces.push(Piece::Text(utf16(&constant)));
                }
            }
            other => text.push(other),
        }
    }
    if !text.is_empty() {
        pieces.push(Piece::Text(utf16(&text)));
    }
    kinds.next().is_none().then_some(pieces)
}

/// Module functions the string lowering calls.
pub(super) struct Helpers {
    pub(super) hash: FuncId,
    pub(super) equals: FuncId,
    digits: FuncId,
    put_long: FuncId,
    put_chars: FuncId,
}

impl Emitter<'_> {
    /// `String.valueOf(object)`: `"null"` or the object's `toString`.
    fn value_of(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        value: Value,
        null: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<Value> {
        let present = b.create_block();
        let joined = b.create_block();
        let string = b.append_block_param(joined, types::I64);
        b.ins().brif(value, present, &[], joined, &[null.into()]);
        b.switch_to_block(present);
        let helper = self
            .object_helpers
            .as_ref()
            .ok_or("funciones de objetos")?
            .to_string;
        let helper = self.module.declare_func_in_func(helper, b.func);
        let call = b.ins().call(helper, &[value, status, arena]);
        let found = b.inst_results(call)[0];
        super::propagate(b, status, result);
        b.ins().jump(joined, &[found.into()]);
        b.switch_to_block(joined);
        Ok(string)
    }

    /// `Double.toString` or `Float.toString` of `value` into a scratch buffer of the arena:
    /// the buffer and its length in units.
    fn decimal(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        value: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<(Value, Value)> {
        let is_float = b.func.dfg.value_type(value) == types::F32;
        let mut signature = self.module.make_signature();
        signature.params.push(AbiParam::new(if is_float {
            types::F32
        } else {
            types::F64
        }));
        signature.params.push(AbiParam::new(types::I64));
        signature.returns.push(AbiParam::new(types::I32));
        let name = if is_float {
            "pumpkin_java_float_to_string"
        } else {
            "pumpkin_java_double_to_string"
        };
        let routine = self
            .module
            .declare_function(name, Linkage::Import, &signature)?;
        let routine = self.module.declare_func_in_func(routine, b.func);
        let bytes = b.ins().iconst(types::I64, i64::from(ARRAY_HEADER) + DECIMAL_UNITS * 2);
        // A `char[]` like any other: the collector reads each object's size in its header.
        let array = super::allocate(b, arena, status, result, bytes);
        let header = b.ins().iconst(types::I64, (Element::Char as i64 + 1) << 32 | DECIMAL_UNITS);
        b.ins().store(MemFlagsData::new(), header, array, 0);
        let scratch = b.ins().iadd_imm_s(array, i64::from(ARRAY_HEADER));
        let call = b.ins().call(routine, &[value, scratch]);
        let length = b.inst_results(call)[0];
        Ok((scratch, b.ins().uextend(types::I64, length)))
    }

    pub(super) fn helper(
        &mut self,
        parameters: &[types::Type],
        result: types::Type,
        body: impl FnOnce(&mut FunctionBuilder<'_>, &[Value], Option<cranelift_codegen::ir::FuncRef>),
        callee: Option<FuncId>,
    ) -> Result<FuncId> {
        let mut context = self.module.make_context();
        context
            .func
            .signature
            .params
            .extend(parameters.iter().map(|&ty| AbiParam::new(ty)));
        context.func.signature.returns.push(AbiParam::new(result));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)?;
        context.func.name = UserFuncName::user(0, id.as_u32());
        let callee =
            callee.map(|callee| self.module.declare_func_in_func(callee, &mut context.func));
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        body(&mut b, &params, callee);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }

    pub(super) fn string_helpers(&mut self, string_id: i64) -> Result<Helpers> {
        let flags = MemFlagsData::new;
        let p = types::I64;
        // `String.hashCode`: `31 * h + c` over the units.
        let hash = self.helper(
            &[p],
            types::I32,
            |b, params, _| {
                let array = params[0];
                let length = b.ins().load(types::I32, flags(), array, 0);
                let head = b.create_block();
                let i = b.append_block_param(head, types::I32);
                let h = b.append_block_param(head, types::I32);
                let body = b.create_block();
                let exit = b.create_block();
                let zero = b.ins().iconst(types::I32, 0);
                b.ins().jump(head, &[zero.into(), zero.into()]);
                b.switch_to_block(head);
                let more = b.ins().icmp(IntCC::SignedLessThan, i, length);
                b.ins().brif(more, body, &[], exit, &[]);
                b.switch_to_block(body);
                let address = unit_address(b, array, i);
                let unit = b.ins().uload16(types::I32, flags(), address, ARRAY_HEADER);
                let scaled = b.ins().imul_imm_s(h, 31);
                let next_h = b.ins().iadd(scaled, unit);
                let next_i = b.ins().iadd_imm_s(i, 1);
                b.ins().jump(head, &[next_i.into(), next_h.into()]);
                b.switch_to_block(exit);
                b.ins().return_(&[h]);
            },
            None,
        )?;
        // `String.equals` on a non-null receiver.
        let equals = self.helper(
            &[p, p],
            types::I32,
            |b, params, _| {
                let (this, other) = (params[0], params[1]);
                let yes = b.create_block();
                let no = b.create_block();
                let present = b.create_block();
                let string = b.create_block();
                let lengths = b.create_block();
                let head = b.create_block();
                let i = b.append_block_param(head, types::I32);
                let body = b.create_block();
                let same = b.ins().icmp(IntCC::Equal, this, other);
                b.ins().brif(same, yes, &[], present, &[]);
                b.switch_to_block(present);
                b.ins().brif(other, string, &[], no, &[]);
                b.switch_to_block(string);
                let id = b.ins().load(types::I64, flags(), other, 0);
                let is_string = b.ins().icmp_imm_s(IntCC::Equal, id, string_id);
                b.ins().brif(is_string, lengths, &[], no, &[]);
                b.switch_to_block(lengths);
                let x = b.ins().load(types::I64, flags(), this, OBJECT_HEADER);
                let y = b.ins().load(types::I64, flags(), other, OBJECT_HEADER);
                let length = b.ins().load(types::I32, flags(), x, 0);
                let other_length = b.ins().load(types::I32, flags(), y, 0);
                let equal = b.ins().icmp(IntCC::Equal, length, other_length);
                let zero = b.ins().iconst(types::I32, 0);
                b.ins().brif(equal, head, &[zero.into()], no, &[]);
                b.switch_to_block(head);
                let more = b.ins().icmp(IntCC::SignedLessThan, i, length);
                b.ins().brif(more, body, &[], yes, &[]);
                b.switch_to_block(body);
                let a = unit_address(b, x, i);
                let a = b.ins().uload16(types::I32, flags(), a, ARRAY_HEADER);
                let c = unit_address(b, y, i);
                let c = b.ins().uload16(types::I32, flags(), c, ARRAY_HEADER);
                let next = b.ins().iadd_imm_s(i, 1);
                let matches = b.ins().icmp(IntCC::Equal, a, c);
                b.ins().brif(matches, head, &[next.into()], no, &[]);
                b.switch_to_block(yes);
                let one = b.ins().iconst(types::I32, 1);
                b.ins().return_(&[one]);
                b.switch_to_block(no);
                let zero = b.ins().iconst(types::I32, 0);
                b.ins().return_(&[zero]);
            },
            None,
        )?;
        // Decimal digits of a `long`, with its sign.
        let digits = self.helper(
            &[types::I64],
            types::I64,
            |b, params, _| {
                let value = params[0];
                let (negative, magnitude) = magnitude(b, value);
                let head = b.create_block();
                let m = b.append_block_param(head, types::I64);
                let n = b.append_block_param(head, types::I64);
                let exit = b.create_block();
                let count = b.append_block_param(exit, types::I64);
                let sign = b.ins().uextend(types::I64, negative);
                b.ins().jump(head, &[magnitude.into(), sign.into()]);
                b.switch_to_block(head);
                let next_n = b.ins().iadd_imm_s(n, 1);
                let ten = b.ins().iconst(types::I64, 10);
                let next_m = b.ins().udiv(m, ten);
                b.ins().brif(
                    next_m,
                    head,
                    &[next_m.into(), next_n.into()],
                    exit,
                    &[next_n.into()],
                );
                b.switch_to_block(exit);
                b.ins().return_(&[count]);
            },
            None,
        )?;
        // `Long.toString` written at `dst`; returns the address after it.
        let put_long = self.helper(
            &[types::I64, p],
            p,
            |b, params, digits| {
                let (value, destination) = (params[0], params[1]);
                let call = b.ins().call(digits.expect("digits"), &[value]);
                let count = b.inst_results(call)[0];
                let bytes = b.ins().imul_imm_s(count, 2);
                let end = b.ins().iadd(destination, bytes);
                let (negative, magnitude) = magnitude(b, value);
                let head = b.create_block();
                let m = b.append_block_param(head, types::I64);
                let at = b.append_block_param(head, p);
                let sign = b.create_block();
                let minus = b.create_block();
                let done = b.create_block();
                b.ins().jump(head, &[magnitude.into(), end.into()]);
                b.switch_to_block(head);
                let previous = b.ins().iadd_imm_s(at, -2);
                let ten = b.ins().iconst(types::I64, 10);
                let digit = b.ins().urem(m, ten);
                let unit = b.ins().iadd_imm_s(digit, i64::from(b'0'));
                b.ins().istore16(flags(), unit, previous, 0);
                let next = b.ins().udiv(m, ten);
                b.ins()
                    .brif(next, head, &[next.into(), previous.into()], sign, &[]);
                b.switch_to_block(sign);
                b.ins().brif(negative, minus, &[], done, &[]);
                b.switch_to_block(minus);
                let dash = b.ins().iconst(types::I32, i64::from(b'-'));
                b.ins().istore16(flags(), dash, destination, 0);
                b.ins().jump(done, &[]);
                b.switch_to_block(done);
                b.ins().return_(&[end]);
            },
            Some(digits),
        )?;
        // A `char[]`'s units copied to `dst`; returns the address after them.
        let put_chars = self.helper(
            &[p, p],
            p,
            |b, params, _| {
                let (array, destination) = (params[0], params[1]);
                let length = b.ins().load(types::I32, flags(), array, 0);
                let head = b.create_block();
                let i = b.append_block_param(head, types::I32);
                let body = b.create_block();
                let exit = b.create_block();
                let zero = b.ins().iconst(types::I32, 0);
                b.ins().jump(head, &[zero.into()]);
                b.switch_to_block(head);
                let more = b.ins().icmp(IntCC::SignedLessThan, i, length);
                b.ins().brif(more, body, &[], exit, &[]);
                b.switch_to_block(body);
                let from = unit_address(b, array, i);
                let unit = b.ins().uload16(types::I32, flags(), from, ARRAY_HEADER);
                let to = unit_address(b, destination, i);
                b.ins().istore16(flags(), unit, to, 0);
                let next = b.ins().iadd_imm_s(i, 1);
                b.ins().jump(head, &[next.into()]);
                b.switch_to_block(exit);
                let wide = b.ins().uextend(types::I64, length);
                let bytes = b.ins().imul_imm_s(wide, 2);
                let end = b.ins().iadd(destination, bytes);
                b.ins().return_(&[end]);
            },
            None,
        )?;
        Ok(Helpers {
            hash,
            equals,
            digits,
            put_long,
            put_chars,
        })
    }

    /// The interned literal: the object at 0 and its `char[]` at 16.
    pub(super) fn literal_data(&mut self, text: &[u16]) -> Result<DataId> {
        if let Some(&data) = self.strings.get(text) {
            return Ok(data);
        }
        let data = self.module.declare_data(
            &format!("pumpkin_aot_string_{}", self.strings.len()),
            Linkage::Local,
            true,
            false,
        )?;
        let mut bytes = Vec::with_capacity(24 + 2 * text.len());
        bytes.extend_from_slice(&self.string_id.to_le_bytes());
        bytes.extend_from_slice(&0_i64.to_le_bytes());
        bytes.extend_from_slice(&(text.len() as i32).to_le_bytes());
        bytes.extend_from_slice(&(Element::Char as i32 + 1).to_le_bytes());
        for unit in text {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let mut description = DataDescription::new();
        description.define(bytes.into_boxed_slice());
        let own = self.module.declare_data_in_data(data, &mut description);
        description.write_data_addr(OBJECT_HEADER as u32, own, i64::from(STRING_BYTES));
        self.module.define_data(data, &description)?;
        self.strings.insert(text.to_vec(), data);
        Ok(data)
    }

    pub(super) fn literal(&mut self, b: &mut FunctionBuilder<'_>, text: &[u16]) -> Result<Value> {
        let data = self.literal_data(text)?;
        let global = self.module.declare_data_in_func(data, b.func);
        Ok(b.ins().symbol_value(types::I64, global))
    }

    fn helpers(&self) -> &Helpers {
        self.helpers.as_ref().expect("funciones de cadenas")
    }

    pub(super) fn string_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: StringCall,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        if let StringCall::Runtime(op) = call {
            return self.runtime_string_call(b, op, stack, status, arena, result);
        }
        let argument = match call {
            StringCall::CharAt | StringCall::Equals => Some(stack.pop().ok_or("pila vacía")?),
            _ => None,
        };
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        let array = b
            .ins()
            .load(types::I64, MemFlagsData::new(), this, OBJECT_HEADER);
        let value = match call {
            StringCall::ToString => this,
            StringCall::Length => b.ins().load(types::I32, MemFlagsData::new(), array, 0),
            StringCall::IsEmpty => {
                let length = b.ins().load(types::I32, MemFlagsData::new(), array, 0);
                let empty = b.ins().icmp_imm_s(IntCC::Equal, length, 0);
                b.ins().uextend(types::I32, empty)
            }
            StringCall::CharAt => {
                let index = argument.expect("índice");
                let length = b.ins().load(types::I32, MemFlagsData::new(), array, 0);
                let outside = b
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, index, length);
                let fail = b.create_block();
                let inside = b.create_block();
                b.ins().brif(outside, fail, &[], inside, &[]);
                b.switch_to_block(fail);
                throw(b, status, result, STRING_INDEX);
                b.switch_to_block(inside);
                let address = unit_address(b, array, index);
                b.ins()
                    .uload16(types::I32, MemFlagsData::new(), address, ARRAY_HEADER)
            }
            StringCall::HashCode => {
                let hash = self
                    .module
                    .declare_func_in_func(self.helpers().hash, b.func);
                let call = b.ins().call(hash, &[array]);
                b.inst_results(call)[0]
            }
            StringCall::Equals => {
                let equals = self
                    .module
                    .declare_func_in_func(self.helpers().equals, b.func);
                let call = b.ins().call(equals, &[this, argument.expect("otro")]);
                b.inst_results(call)[0]
            }
            StringCall::Runtime(_) => unreachable!("lowered above"),
        };
        stack.push(value);
        Ok(())
    }

    /// Dispatches `java.lang.CharSequence` interface calls over `String` and `StringBuilder`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn char_sequence_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: CharSequenceCall,
        builder_id: i64,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
        on_other: impl FnOnce(&mut Self, &mut FunctionBuilder<'_>) -> Result<()>,
    ) -> Result<()> {
        let (parameters, returned) = call.signature();
        let (str_call, bld_call) = call.as_string_and_builder();
        let arguments = stack.split_off(stack.len() - parameters.len());
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        let id = b.ins().load(types::I64, MemFlagsData::new(), this, 0);
        let string_block = b.create_block();
        let check_builder = b.create_block();
        let builder_block = b.create_block();
        let other_block = b.create_block();
        let done = b.create_block();
        b.append_block_param(done, returned.ty());
        let is_string = b.ins().icmp_imm_s(IntCC::Equal, id, self.string_id);
        b.ins().brif(is_string, string_block, &[], check_builder, &[]);
        b.switch_to_block(string_block);
        let mut branch_stack = Vec::with_capacity(1 + arguments.len());
        branch_stack.push(this);
        branch_stack.extend_from_slice(&arguments);
        self.string_call(b, str_call, &mut branch_stack, status, arena, result)?;
        let res = branch_stack.pop().ok_or("pila vacía")?;
        b.ins().jump(done, &[res.into()]);
        b.switch_to_block(check_builder);
        let is_builder = b.ins().icmp_imm_s(IntCC::Equal, id, builder_id);
        b.ins().brif(is_builder, builder_block, &[], other_block, &[]);
        b.switch_to_block(builder_block);
        branch_stack.clear();
        branch_stack.push(this);
        branch_stack.extend_from_slice(&arguments);
        self.builder_call(b, bld_call, &mut branch_stack, status, arena, result)?;
        let res = branch_stack.pop().ok_or("pila vacía")?;
        b.ins().jump(done, &[res.into()]);
        b.switch_to_block(other_block);
        on_other(self, b)?;
        let fallback = super::zero(b, returned);
        b.ins().jump(done, &[fallback.into()]);
        b.switch_to_block(done);
        stack.push(b.block_params(done)[0]);
        Ok(())
    }

    /// `pumpkin_string_op(op, this, a, b, status, arena, string id, char[] tag)`.
    fn runtime_string_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        op: u8,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        self.string_op(b, op, false, stack, status, arena, result)
    }

    /// A static method of `static_runtime`, its first argument as the string.
    pub(super) fn static_string_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        (op, nullable): (u8, bool),
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        self.string_op(b, op, nullable, stack, status, arena, result)
    }

    #[allow(clippy::too_many_arguments)]
    fn string_op(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        op: u8,
        nullable: bool,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let (parameters, returned) = StringCall::Runtime(op).signature();
        let arguments = stack.split_off(stack.len() - parameters.len());
        let this = stack.pop().ok_or("pila vacía")?;
        if !nullable {
            super::null_check(b, status, result, this);
        }
        let mut signature = self.module.make_signature();
        signature
            .params
            .extend((0..8).map(|_| cranelift_codegen::ir::AbiParam::new(types::I64)));
        signature
            .returns
            .push(cranelift_codegen::ir::AbiParam::new(types::I64));
        let routine = self.module.declare_function(
            "pumpkin_string_op",
            cranelift_module::Linkage::Import,
            &signature,
        )?;
        let routine = self.module.declare_func_in_func(routine, b.func);
        let mut words = vec![b.ins().iconst(types::I64, i64::from(op)), this];
        for (&kind, &value) in parameters.iter().zip(&arguments) {
            words.push(if kind == Kind::Int {
                b.ins().sextend(types::I64, value)
            } else {
                value
            });
        }
        while words.len() < 4 {
            words.push(b.ins().iconst(types::I64, 0));
        }
        if RUNTIME[op as usize].0 == "compile" {
            words[3] = b.ins().iconst(types::I64, self.pattern_id);
        }
        let id = b.ins().iconst(types::I64, self.string_id);
        let tag = b.ins().iconst(types::I64, i64::from(super::char_tag()));
        words.extend([status, arena, id, tag]);
        let call = b.ins().call(routine, &words);
        let word = b.inst_results(call)[0];
        super::propagate(b, status, result);
        stack.push(match returned {
            Kind::Int => b.ins().ireduce(types::I32, word),
            Kind::Double => b.ins().bitcast(types::F64, MemFlagsData::new(), word),
            Kind::Float => {
                let bits = b.ins().ireduce(types::I32, word);
                b.ins().bitcast(types::F32, MemFlagsData::new(), bits)
            }
            _ => word,
        });
        Ok(())
    }

    /// `makeConcatWithConstants`: the length first, then one `char[]` filled piece by piece.
    pub(super) fn concat(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        pieces: &[Piece],
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let count = pieces.iter().filter(|piece| piece.kind().is_some()).count();
        let mut arguments = stack.split_off(stack.len() - count).into_iter();
        let null = self.literal(b, &utf16("null"))?;
        let truth = self.literal(b, &utf16("true"))?;
        let falsity = self.literal(b, &utf16("false"))?;
        let digits = self
            .module
            .declare_func_in_func(self.helpers().digits, b.func);
        let put_long = self
            .module
            .declare_func_in_func(self.helpers().put_long, b.func);
        let put_chars = self
            .module
            .declare_func_in_func(self.helpers().put_chars, b.func);
        // Each piece as a value to write: a string object for texts, strings and booleans,
        // and the units the C routine wrote for a float or a double.
        let mut parts = Vec::new();
        let mut total = b.ins().iconst(types::I64, 0);
        for piece in pieces {
            let (part, length) = match piece {
                Piece::Text(text) => {
                    let object = self.literal(b, text)?;
                    (object, b.ins().iconst(types::I64, text.len() as i64))
                }
                Piece::Str => {
                    let value = arguments.next().ok_or("argumento")?;
                    let object = b.ins().select(value, value, null);
                    (object, string_length(b, object))
                }
                Piece::Object => {
                    let value = arguments.next().ok_or("argumento")?;
                    let object = self.value_of(b, value, null, status, arena, result)?;
                    (object, string_length(b, object))
                }
                Piece::Boolean => {
                    let value = arguments.next().ok_or("argumento")?;
                    let object = b.ins().select(value, truth, falsity);
                    (object, string_length(b, object))
                }
                Piece::Char => {
                    let value = arguments.next().ok_or("argumento")?;
                    (value, b.ins().iconst(types::I64, 1))
                }
                Piece::Int | Piece::Long => {
                    let value = arguments.next().ok_or("argumento")?;
                    let wide = if matches!(piece, Piece::Int) {
                        b.ins().sextend(types::I64, value)
                    } else {
                        value
                    };
                    let call = b.ins().call(digits, &[wide]);
                    (wide, b.inst_results(call)[0])
                }
                Piece::Float | Piece::Double => {
                    let value = arguments.next().ok_or("argumento")?;
                    self.decimal(b, value, status, arena, result)?
                }
            };
            total = b.ins().iadd(total, length);
            parts.push((part, length));
        }
        let units = b.ins().imul_imm_s(total, 2);
        let bytes = b.ins().iadd_imm_s(units, i64::from(ARRAY_HEADER));
        let array = super::allocate(b, arena, status, result, bytes);
        let length = b.ins().ireduce(types::I32, total);
        b.ins().store(MemFlagsData::new(), length, array, 0);
        let tag = b.ins().iconst(types::I32, Element::Char as i64 + 1);
        b.ins().store(MemFlagsData::new(), tag, array, 4);
        let size = b.ins().iconst(types::I64, i64::from(STRING_BYTES));
        let string = super::allocate(b, arena, status, result, size);
        let id = b.ins().iconst(types::I64, self.string_id);
        b.ins().store(MemFlagsData::new(), id, string, 0);
        b.ins()
            .store(MemFlagsData::new(), array, string, OBJECT_HEADER);
        let mut at = b.ins().iadd_imm_s(array, i64::from(ARRAY_HEADER));
        let copy_units = self
            .module
            .declare_func_in_func(self.builders().copy_units, b.func);
        for (piece, (part, length)) in pieces.iter().zip(parts) {
            at = match piece {
                Piece::Text(_) | Piece::Str | Piece::Boolean | Piece::Object => {
                    let chars = b
                        .ins()
                        .load(types::I64, MemFlagsData::new(), part, OBJECT_HEADER);
                    let call = b.ins().call(put_chars, &[chars, at]);
                    b.inst_results(call)[0]
                }
                Piece::Char => {
                    b.ins().istore16(MemFlagsData::new(), part, at, 0);
                    b.ins().iadd_imm_s(at, 2)
                }
                Piece::Int | Piece::Long => {
                    let call = b.ins().call(put_long, &[part, at]);
                    b.inst_results(call)[0]
                }
                Piece::Float | Piece::Double => {
                    let call = b.ins().call(copy_units, &[part, at, length]);
                    b.inst_results(call)[0]
                }
            };
        }
        stack.push(string);
        Ok(())
    }
}

/// `String.valueOf` and the `toString` of the boxes, as a concatenation of one piece.
pub(super) fn static_call(member: &MemberRef<'_>) -> Option<Piece> {
    let descriptor = member.name_and_type.descriptor.as_ref();
    let argument = descriptor
        .strip_prefix('(')?
        .strip_suffix(")Ljava/lang/String;")?;
    if member.class_name == STRING
        && member.name_and_type.name == "valueOf"
        && argument == "Ljava/lang/Object;"
    {
        return Some(Piece::Object);
    }
    let piece = match argument {
        "I" => Piece::Int,
        "J" => Piece::Long,
        "C" => Piece::Char,
        "Z" => Piece::Boolean,
        "F" => Piece::Float,
        "D" => Piece::Double,
        _ => return None,
    };
    let owner = match piece {
        Piece::Int => "java/lang/Integer",
        Piece::Long => "java/lang/Long",
        Piece::Char => "java/lang/Character",
        Piece::Boolean => "java/lang/Boolean",
        Piece::Float => "java/lang/Float",
        _ => "java/lang/Double",
    };
    let name = member.name_and_type.name.as_ref();
    let class = member.class_name.as_ref();
    ((class == STRING && name == "valueOf") || (class == owner && name == "toString"))
        .then_some(piece)
}

fn string_length(b: &mut FunctionBuilder<'_>, string: Value) -> Value {
    let array = b
        .ins()
        .load(types::I64, MemFlagsData::new(), string, OBJECT_HEADER);
    let length = b.ins().load(types::I32, MemFlagsData::new(), array, 0);
    b.ins().uextend(types::I64, length)
}

fn unit_address(b: &mut FunctionBuilder<'_>, array: Value, index: Value) -> Value {
    let index = b.ins().uextend(types::I64, index);
    let offset = b.ins().imul_imm_s(index, 2);
    b.ins().iadd(array, offset)
}

/// The sign and the unsigned magnitude, exact for `Long.MIN_VALUE`.
fn magnitude(b: &mut FunctionBuilder<'_>, value: Value) -> (Value, Value) {
    let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, value, 0);
    let negated = b.ins().ineg(value);
    (negative, b.ins().select(negative, negated, value))
}

pub(super) const STRING_BUILDER: &str = "java/lang/StringBuilder";
/// A builder: its `char[]` at 8 and its count, as a `long`, at 16.
pub(super) const BUILDER_BYTES: i32 = 24;
const BUILDER_COUNT: i32 = 16;
/// `new StringBuilder()`'s capacity.
const DEFAULT_CAPACITY: i64 = 16;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BuilderCall {
    Init,
    InitCapacity,
    InitString,
    AppendString,
    AppendObject,
    AppendInt,
    AppendLong,
    AppendChar,
    AppendBoolean,
    AppendFloat,
    AppendDouble,
    ToString,
    Length,
    IsEmpty,
    CharAt,
    SubSequence,
}

impl BuilderCall {
    /// Arguments after the receiver, and the result.
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::Init => (&[], Kind::Void),
            Self::InitCapacity => (&[Kind::Int], Kind::Void),
            Self::InitString => (&[Kind::Ref], Kind::Void),
            Self::AppendString | Self::AppendObject => (&[Kind::Ref], Kind::Ref),
            Self::AppendInt | Self::AppendChar | Self::AppendBoolean => (&[Kind::Int], Kind::Ref),
            Self::AppendFloat => (&[Kind::Float], Kind::Ref),
            Self::AppendDouble => (&[Kind::Double], Kind::Ref),
            Self::AppendLong => (&[Kind::Long], Kind::Ref),
            Self::ToString => (&[], Kind::Ref),
            Self::Length | Self::IsEmpty => (&[], Kind::Int),
            Self::CharAt => (&[Kind::Int], Kind::Int),
            Self::SubSequence => (&[Kind::Int, Kind::Int], Kind::Ref),
        }
    }
}

/// `invokespecial` reaches the constructors and `invokevirtual` the other methods.
pub(super) fn builder_call(member: &MemberRef<'_>, special: bool) -> Option<BuilderCall> {
    if member.class_name != STRING_BUILDER {
        return None;
    }
    let call = match (
        member.name_and_type.name.as_ref(),
        member.name_and_type.descriptor.as_ref(),
    ) {
        ("<init>", "()V") => BuilderCall::Init,
        ("<init>", "(I)V") => BuilderCall::InitCapacity,
        ("<init>", "(Ljava/lang/String;)V") => BuilderCall::InitString,
        ("append", "(Ljava/lang/String;)Ljava/lang/StringBuilder;") => BuilderCall::AppendString,
        ("append", "(Ljava/lang/Object;)Ljava/lang/StringBuilder;") => BuilderCall::AppendObject,
        ("append", "(I)Ljava/lang/StringBuilder;") => BuilderCall::AppendInt,
        ("append", "(J)Ljava/lang/StringBuilder;") => BuilderCall::AppendLong,
        ("append", "(C)Ljava/lang/StringBuilder;") => BuilderCall::AppendChar,
        ("append", "(Z)Ljava/lang/StringBuilder;") => BuilderCall::AppendBoolean,
        ("append", "(F)Ljava/lang/StringBuilder;") => BuilderCall::AppendFloat,
        ("append", "(D)Ljava/lang/StringBuilder;") => BuilderCall::AppendDouble,
        ("toString", "()Ljava/lang/String;") => BuilderCall::ToString,
        ("length", "()I") => BuilderCall::Length,
        ("isEmpty", "()Z") => BuilderCall::IsEmpty,
        ("charAt", "(I)C") => BuilderCall::CharAt,
        ("subSequence", "(II)Ljava/lang/CharSequence;")
        | ("substring", "(II)Ljava/lang/String;") => BuilderCall::SubSequence,
        _ => return None,
    };
    let constructor = matches!(
        call,
        BuilderCall::Init | BuilderCall::InitCapacity | BuilderCall::InitString
    );
    (constructor == special).then_some(call)
}

/// Module functions of `StringBuilder`.
pub(super) struct BuilderHelpers {
    copy_units: FuncId,
    room: FuncId,
}

impl Emitter<'_> {
    pub(super) fn builder_helpers(&mut self) -> Result<BuilderHelpers> {
        let flags = MemFlagsData::new;
        let p = types::I64;
        // `count` units from `from` to `to`; returns the address after them.
        let copy_units = self.helper(
            &[p, p, types::I64],
            p,
            |b, params, _| {
                let (from, to, count) = (params[0], params[1], params[2]);
                let head = b.create_block();
                let i = b.append_block_param(head, types::I64);
                let body = b.create_block();
                let exit = b.create_block();
                let zero = b.ins().iconst(types::I64, 0);
                b.ins().jump(head, &[zero.into()]);
                b.switch_to_block(head);
                let more = b.ins().icmp(IntCC::SignedLessThan, i, count);
                b.ins().brif(more, body, &[], exit, &[]);
                b.switch_to_block(body);
                let offset = b.ins().imul_imm_s(i, 2);
                let source = b.ins().iadd(from, offset);
                let unit = b.ins().uload16(types::I32, flags(), source, 0);
                let target = b.ins().iadd(to, offset);
                b.ins().istore16(flags(), unit, target, 0);
                let next = b.ins().iadd_imm_s(i, 1);
                b.ins().jump(head, &[next.into()]);
                b.switch_to_block(exit);
                let bytes = b.ins().imul_imm_s(count, 2);
                let end = b.ins().iadd(to, bytes);
                b.ins().return_(&[end]);
            },
            None,
        )?;
        // Room for `extra` units: grows the array to `max(needed, 2 * capacity + 2)` as the
        // JDK does, moves the count, and returns where the new units go.
        let room = self.helper(
            &[p, types::I64, p, p],
            p,
            |b, params, copy| {
                let (builder, extra, status, arena) = (params[0], params[1], params[2], params[3]);
                let array = b.ins().load(types::I64, flags(), builder, OBJECT_HEADER);
                let count = b.ins().load(types::I64, flags(), builder, BUILDER_COUNT);
                let capacity = b.ins().load(types::I32, flags(), array, 0);
                let capacity = b.ins().uextend(types::I64, capacity);
                let needed = b.ins().iadd(count, extra);
                let grow = b.create_block();
                let ready = b.create_block();
                let current = b.append_block_param(ready, p);
                let full = b.ins().icmp(IntCC::SignedGreaterThan, needed, capacity);
                b.ins().brif(full, grow, &[], ready, &[array.into()]);
                b.switch_to_block(grow);
                let doubled = b.ins().imul_imm_s(capacity, 2);
                let doubled = b.ins().iadd_imm_s(doubled, 2);
                let size = b.ins().smax(doubled, needed);
                let units = b.ins().imul_imm_s(size, 2);
                let bytes = b.ins().iadd_imm_s(units, i64::from(ARRAY_HEADER));
                let grown = super::allocate(b, arena, status, Kind::Long, bytes);
                let length = b.ins().ireduce(types::I32, size);
                b.ins().store(flags(), length, grown, 0);
                let tag = b.ins().iconst(types::I32, Element::Char as i64 + 1);
                b.ins().store(flags(), tag, grown, 4);
                let from = b.ins().iadd_imm_s(array, i64::from(ARRAY_HEADER));
                let to = b.ins().iadd_imm_s(grown, i64::from(ARRAY_HEADER));
                b.ins().call(copy.expect("copia"), &[from, to, count]);
                b.ins().store(flags(), grown, builder, OBJECT_HEADER);
                b.ins().jump(ready, &[grown.into()]);
                b.switch_to_block(ready);
                b.ins().store(flags(), needed, builder, BUILDER_COUNT);
                let offset = b.ins().imul_imm_s(count, 2);
                let at = b.ins().iadd(current, offset);
                let at = b.ins().iadd_imm_s(at, i64::from(ARRAY_HEADER));
                b.ins().return_(&[at]);
            },
            Some(copy_units),
        )?;
        Ok(BuilderHelpers { copy_units, room })
    }

    fn builders(&self) -> &BuilderHelpers {
        self.builder_helpers
            .as_ref()
            .expect("funciones de StringBuilder")
    }

    /// The units a builder's new `char[]` of `capacity` holds, as `new StringBuilder(n)`.
    fn builder_array(
        b: &mut FunctionBuilder<'_>,
        builder: Value,
        capacity: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) {
        let units = b.ins().imul_imm_s(capacity, 2);
        let bytes = b.ins().iadd_imm_s(units, i64::from(ARRAY_HEADER));
        let array = super::allocate(b, arena, status, result, bytes);
        let length = b.ins().ireduce(types::I32, capacity);
        b.ins().store(MemFlagsData::new(), length, array, 0);
        let tag = b.ins().iconst(types::I32, Element::Char as i64 + 1);
        b.ins().store(MemFlagsData::new(), tag, array, 4);
        b.ins()
            .store(MemFlagsData::new(), array, builder, OBJECT_HEADER);
    }

    /// Reserves `extra` units, leaving the caller when the arena is full.
    fn room(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        builder: Value,
        extra: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Value {
        let room = self
            .module
            .declare_func_in_func(self.builders().room, b.func);
        let call = b.ins().call(room, &[builder, extra, status, arena]);
        let at = b.inst_results(call)[0];
        let thrown = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
        let propagate = b.create_block();
        let next = b.create_block();
        b.ins().brif(thrown, propagate, &[], next, &[]);
        b.switch_to_block(propagate);
        super::exceptions::unwind(b, result);
        b.switch_to_block(next);
        at
    }

    #[expect(clippy::too_many_lines)]
    pub(super) fn builder_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: BuilderCall,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let arg_count = call.signature().0.len();
        if stack.len() < arg_count {
            return Err("pila vacía".into());
        }
        let arguments = stack.split_off(stack.len() - arg_count);
        let argument = arguments.first().copied();
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        if matches!(
            call,
            BuilderCall::AppendString
                | BuilderCall::AppendObject
                | BuilderCall::AppendInt
                | BuilderCall::AppendLong
                | BuilderCall::AppendChar
                | BuilderCall::AppendBoolean
                | BuilderCall::AppendFloat
                | BuilderCall::AppendDouble
        ) {
            self.guard_mutation(b, arena, status, result, this)?;
        }
        let flags = MemFlagsData::new;
        match call {
            BuilderCall::Init => {
                let capacity = b.ins().iconst(types::I64, DEFAULT_CAPACITY);
                Self::builder_array(b, this, capacity, status, arena, result);
            }
            BuilderCall::InitCapacity => {
                let capacity = argument.ok_or("capacidad")?;
                let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, capacity, 0);
                let fail = b.create_block();
                let next = b.create_block();
                b.ins().brif(negative, fail, &[], next, &[]);
                b.switch_to_block(fail);
                throw(b, status, result, super::NEGATIVE_ARRAY_SIZE);
                b.switch_to_block(next);
                let capacity = b.ins().sextend(types::I64, capacity);
                Self::builder_array(b, this, capacity, status, arena, result);
            }
            BuilderCall::InitString => {
                let string = argument.ok_or("cadena")?;
                super::null_check(b, status, result, string);
                let length = string_length(b, string);
                let capacity = b.ins().iadd_imm_s(length, DEFAULT_CAPACITY);
                Self::builder_array(b, this, capacity, status, arena, result);
                self.append_string(b, this, string, status, arena, result)?;
            }
            BuilderCall::AppendString | BuilderCall::AppendBoolean => {
                let value = argument.ok_or("valor")?;
                let string = if call == BuilderCall::AppendString {
                    let null = self.literal(b, &utf16("null"))?;
                    b.ins().select(value, value, null)
                } else {
                    let truth = self.literal(b, &utf16("true"))?;
                    let falsity = self.literal(b, &utf16("false"))?;
                    b.ins().select(value, truth, falsity)
                };
                self.append_string(b, this, string, status, arena, result)?;
                stack.push(this);
            }
            BuilderCall::AppendObject => {
                let value = argument.ok_or("valor")?;
                let null = self.literal(b, &utf16("null"))?;
                let string = self.value_of(b, value, null, status, arena, result)?;
                self.append_string(b, this, string, status, arena, result)?;
                stack.push(this);
            }
            BuilderCall::AppendInt | BuilderCall::AppendLong => {
                let value = argument.ok_or("valor")?;
                let wide = if call == BuilderCall::AppendInt {
                    b.ins().sextend(types::I64, value)
                } else {
                    value
                };
                let digits = self
                    .module
                    .declare_func_in_func(self.helpers().digits, b.func);
                let count = b.ins().call(digits, &[wide]);
                let count = b.inst_results(count)[0];
                let at = self.room(b, this, count, status, arena, result);
                let put_long = self
                    .module
                    .declare_func_in_func(self.helpers().put_long, b.func);
                b.ins().call(put_long, &[wide, at]);
                stack.push(this);
            }
            BuilderCall::AppendFloat | BuilderCall::AppendDouble => {
                let value = argument.ok_or("valor")?;
                let (scratch, length) = self.decimal(b, value, status, arena, result)?;
                let at = self.room(b, this, length, status, arena, result);
                let copy = self
                    .module
                    .declare_func_in_func(self.builders().copy_units, b.func);
                b.ins().call(copy, &[scratch, at, length]);
                stack.push(this);
            }
            BuilderCall::AppendChar => {
                let value = argument.ok_or("valor")?;
                let one = b.ins().iconst(types::I64, 1);
                let at = self.room(b, this, one, status, arena, result);
                b.ins().istore16(flags(), value, at, 0);
                stack.push(this);
            }
            BuilderCall::ToString => {
                let count = b.ins().load(types::I64, flags(), this, BUILDER_COUNT);
                let zero = b.ins().iconst(types::I64, 0);
                let string = self.slice_builder_string(b, this, zero, count, status, arena, result);
                stack.push(string);
            }
            BuilderCall::Length => {
                let count = b.ins().load(types::I64, flags(), this, BUILDER_COUNT);
                stack.push(b.ins().ireduce(types::I32, count));
            }
            BuilderCall::IsEmpty => {
                let count = b.ins().load(types::I64, flags(), this, BUILDER_COUNT);
                let empty = b.ins().icmp_imm_s(IntCC::Equal, count, 0);
                stack.push(b.ins().uextend(types::I32, empty));
            }
            BuilderCall::CharAt => {
                let index = argument.ok_or("índice")?;
                let count = b.ins().load(types::I64, flags(), this, BUILDER_COUNT);
                let count = b.ins().ireduce(types::I32, count);
                let outside = b
                    .ins()
                    .icmp(IntCC::UnsignedGreaterThanOrEqual, index, count);
                let fail = b.create_block();
                let inside = b.create_block();
                b.ins().brif(outside, fail, &[], inside, &[]);
                b.switch_to_block(fail);
                throw(b, status, result, STRING_INDEX);
                b.switch_to_block(inside);
                let array = b.ins().load(types::I64, flags(), this, OBJECT_HEADER);
                let address = unit_address(b, array, index);
                stack.push(b.ins().uload16(types::I32, flags(), address, ARRAY_HEADER));
            }
            BuilderCall::SubSequence => {
                let (start, end) = (arguments[0], arguments[1]);
                let count = b.ins().load(types::I64, flags(), this, BUILDER_COUNT);
                let count32 = b.ins().ireduce(types::I32, count);
                let neg_start = b.ins().icmp_imm_s(IntCC::SignedLessThan, start, 0);
                let end_past = b.ins().icmp(IntCC::SignedGreaterThan, end, count32);
                let bad_order = b.ins().icmp(IntCC::SignedGreaterThan, start, end);
                let bad = b.ins().bor(neg_start, end_past);
                let bad = b.ins().bor(bad, bad_order);
                let fail = b.create_block();
                let inside = b.create_block();
                b.ins().brif(bad, fail, &[], inside, &[]);
                b.switch_to_block(fail);
                throw(b, status, result, STRING_INDEX);
                b.switch_to_block(inside);
                let start64 = b.ins().sextend(types::I64, start);
                let end64 = b.ins().sextend(types::I64, end);
                let len = b.ins().isub(end64, start64);
                let string = self.slice_builder_string(b, this, start64, len, status, arena, result);
                stack.push(string);
            }
        }
        Ok(())
    }

    /// Allocates a `String` holding `len` UTF-16 units copied from `builder` starting at `start`.
    #[allow(clippy::too_many_arguments)]
    fn slice_builder_string(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        builder: Value,
        start: Value,
        len: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Value {
        let flags = MemFlagsData::new;
        let units = b.ins().imul_imm_s(len, 2);
        let bytes = b.ins().iadd_imm_s(units, i64::from(ARRAY_HEADER));
        let array = super::allocate(b, arena, status, result, bytes);
        let length = b.ins().ireduce(types::I32, len);
        b.ins().store(flags(), length, array, 0);
        let tag = b.ins().iconst(types::I32, Element::Char as i64 + 1);
        b.ins().store(flags(), tag, array, 4);
        let source = b.ins().load(types::I64, flags(), builder, OBJECT_HEADER);
        let byte_offset = b.ins().imul_imm_s(start, 2);
        let from = b.ins().iadd(source, byte_offset);
        let from = b.ins().iadd_imm_s(from, i64::from(ARRAY_HEADER));
        let to = b.ins().iadd_imm_s(array, i64::from(ARRAY_HEADER));
        let copy = self
            .module
            .declare_func_in_func(self.builders().copy_units, b.func);
        b.ins().call(copy, &[from, to, len]);
        let size = b.ins().iconst(types::I64, i64::from(STRING_BYTES));
        let string = super::allocate(b, arena, status, result, size);
        let id = b.ins().iconst(types::I64, self.string_id);
        b.ins().store(flags(), id, string, 0);
        b.ins().store(flags(), array, string, OBJECT_HEADER);
        string
    }

    fn append_string(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        builder: Value,
        string: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let length = string_length(b, string);
        let at = self.room(b, builder, length, status, arena, result);
        let chars = b
            .ins()
            .load(types::I64, MemFlagsData::new(), string, OBJECT_HEADER);
        let put_chars = self
            .module
            .declare_func_in_func(self.helpers().put_chars, b.func);
        b.ins().call(put_chars, &[chars, at]);
        Ok(())
    }
}
