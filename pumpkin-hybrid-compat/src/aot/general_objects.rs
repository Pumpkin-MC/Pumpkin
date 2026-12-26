//! `equals` and `hashCode` on any object. Two module functions switch on the class id:
//! strings and boxes use their own comparison, a class of the JAR that overrides the method
//! calls its compiled override, and the rest take `Object`'s. `Object.equals` is identity, and
//! `Object.hashCode` an identity hash of the module's own: the JVM's is arbitrary, and what a
//! method keeps in hashed maps must work.

use super::boxes::{BOXES, box_equals, box_hash};
use super::{Emitter, FuncId, Key, Kind, MemberRef, OBJECT_HEADER, Plain, Value};
use crate::Result;
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, UserFuncName, types};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::Module;
use std::collections::HashMap;

/// Nestings `toString` follows before it reports the JVM's `StackOverflowError` unsupported.
const MAX_DEPTH: i64 = 512;

/// What the `toString` function passes down while it renders.
struct Text {
    own: cranelift_codegen::ir::FuncRef,
    depth: cranelift_codegen::ir::GlobalValue,
    builder: i64,
    status: Value,
    arena: Value,
}

pub(super) const EQUALS: (&str, &str) = ("equals", "(Ljava/lang/Object;)Z");
pub(super) const HASH_CODE: (&str, &str) = ("hashCode", "()I");
pub(super) const TO_STRING: (&str, &str) = ("toString", "()Ljava/lang/String;");

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ObjectCall {
    Equals,
    HashCode,
    ToString,
}

impl ObjectCall {
    /// Arguments after the receiver, and the result.
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::Equals => (&[Kind::Ref], Kind::Int),
            Self::HashCode => (&[], Kind::Int),
            Self::ToString => (&[], Kind::Ref),
        }
    }

    const fn method(self) -> (&'static str, &'static str) {
        match self {
            Self::Equals => EQUALS,
            Self::HashCode => HASH_CODE,
            Self::ToString => TO_STRING,
        }
    }
}

/// `equals` or `hashCode` on a reference whose class the frontend knows.
/// `java.util.Objects`: the null checks, and `equals`, `hashCode` and `hash` through the
/// objects' own `equals` and `hashCode`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ObjectsCall {
    RequireNonNull,
    RequireNonNullMessage,
    Equals,
    HashCode,
    Hash,
    /// `isNull` and `nonNull`, which only look at the reference.
    IsNull,
    NonNull,
    /// Kotlin's `Intrinsics.checkNotNull*`: `requireNonNull` without a result.
    CheckNotNull,
    CheckNotNullMessage,
}

impl ObjectsCall {
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::RequireNonNull => (&[Kind::Ref], Kind::Ref),
            Self::RequireNonNullMessage => (&[Kind::Ref, Kind::Ref], Kind::Ref),
            Self::Equals => (&[Kind::Ref, Kind::Ref], Kind::Int),
            Self::HashCode | Self::Hash | Self::IsNull | Self::NonNull => (&[Kind::Ref], Kind::Int),
            Self::CheckNotNull => (&[Kind::Ref], Kind::Void),
            Self::CheckNotNullMessage => (&[Kind::Ref, Kind::Ref], Kind::Void),
        }
    }

    /// Whether the call reaches the objects' `equals` and `hashCode`.
    pub(super) const fn compares(self) -> bool {
        matches!(self, Self::Equals | Self::HashCode | Self::Hash)
    }
}

pub(super) fn objects_call(member: &MemberRef<'_>) -> Option<ObjectsCall> {
    if member.class_name == KOTLIN_INTRINSICS {
        return kotlin_intrinsic(member);
    }
    if member.class_name != "java/util/Objects" {
        return None;
    }
    Some(
        match (
            member.name_and_type.name.as_ref(),
            member.name_and_type.descriptor.as_ref(),
        ) {
            ("requireNonNull", "(Ljava/lang/Object;)Ljava/lang/Object;") => {
                ObjectsCall::RequireNonNull
            }
            ("requireNonNull", "(Ljava/lang/Object;Ljava/lang/String;)Ljava/lang/Object;") => {
                ObjectsCall::RequireNonNullMessage
            }
            ("equals", "(Ljava/lang/Object;Ljava/lang/Object;)Z") => ObjectsCall::Equals,
            ("hashCode", "(Ljava/lang/Object;)I") => ObjectsCall::HashCode,
            ("hash", "([Ljava/lang/Object;)I") => ObjectsCall::Hash,
            ("isNull", "(Ljava/lang/Object;)Z") => ObjectsCall::IsNull,
            ("nonNull", "(Ljava/lang/Object;)Z") => ObjectsCall::NonNull,
            _ => return None,
        },
    )
}

/// The class of the checks the Kotlin compiler emits in every function: the most called
/// class of a Kotlin mod (Cobblemon: 5 600 calls). They are served as `Objects`' are; the rest
/// of the Kotlin standard library compiles from its bytecode.
const KOTLIN_INTRINSICS: &str = "kotlin/jvm/internal/Intrinsics";

// shortcut: a failed check throws a `NullPointerException` without Kotlin's message (the
// parameter or expression); give it the message if a mod prints or matches it.
fn kotlin_intrinsic(member: &MemberRef<'_>) -> Option<ObjectsCall> {
    Some(
        match (
            member.name_and_type.name.as_ref(),
            member.name_and_type.descriptor.as_ref(),
        ) {
            ("checkNotNull", "(Ljava/lang/Object;)V") => ObjectsCall::CheckNotNull,
            (
                "checkNotNull" | "checkNotNullParameter" | "checkNotNullExpressionValue",
                "(Ljava/lang/Object;Ljava/lang/String;)V",
            ) => ObjectsCall::CheckNotNullMessage,
            ("areEqual", "(Ljava/lang/Object;Ljava/lang/Object;)Z") => ObjectsCall::Equals,
            _ => return None,
        },
    )
}

pub(super) fn object_call(member: &MemberRef<'_>, plain: &Plain) -> Option<ObjectCall> {
    let method = (
        member.name_and_type.name.as_ref(),
        member.name_and_type.descriptor.as_ref(),
    );
    let call = if method == EQUALS {
        ObjectCall::Equals
    } else if method == HASH_CODE {
        ObjectCall::HashCode
    } else if method == TO_STRING {
        ObjectCall::ToString
    } else {
        return None;
    };
    plain
        .is_reference(member.class_name.as_ref())
        .then_some(call)
}

/// The JAR's overrides of `method`: what a call through `Object` can reach.
pub(super) fn overrides(plain: &Plain, method: (&str, &str)) -> Vec<Key> {
    plain
        .by_signature
        .get(&(method.0.to_owned(), method.1.to_owned()))
        .cloned()
        .unwrap_or_default()
}

/// The module functions `equals(this, other, status, arena)` and `hashCode(this, status,
/// arena)` for non-null receivers.
pub(super) struct ObjectHelpers {
    pub(super) equals: FuncId,
    pub(super) hash: FuncId,
    pub(super) to_string: FuncId,
}

impl Emitter<'_> {
    pub(super) fn object_helpers(
        &mut self,
        plain: &Plain,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
    ) -> Result<ObjectHelpers> {
        let equals = self.object_helper(plain, ids, ObjectCall::Equals)?;
        let hash = self.object_helper(plain, ids, ObjectCall::HashCode)?;
        // Declared now and defined once the maps' functions exist: lists and maps print
        // through their snapshots.
        let mut signature = self.module.make_signature();
        signature
            .params
            .extend((0..3).map(|_| AbiParam::new(types::I64)));
        signature.returns.push(AbiParam::new(types::I64));
        let to_string = self.module.declare_anonymous_function(&signature)?;
        Ok(ObjectHelpers {
            equals,
            hash,
            to_string,
        })
    }

    /// `toString(this, status, arena)`, as the JDK writes it: a string is itself, a box its
    /// value, a builder its contents and a class of the JAR its compiled override. A list or
    /// a set is `[a, b]`, a map `{k=v}` and an entry `k=v`, each element through this same
    /// function in iteration order, and an exception its class with `: message`. An object
    /// without one prints an identity hash; the text of a JVM exception's message reports
    /// `UNSUPPORTED`, as an override that did not compile does, and so does a nesting deeper than
    /// `MAX_DEPTH`, which the JVM would end with a `StackOverflowError`.
    pub(super) fn define_string_helper(
        &mut self,
        plain: &Plain,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
    ) -> Result<()> {
        use super::boxes::BoxType;
        use super::strings::{BuilderCall, Piece};
        let id = self
            .object_helpers
            .as_ref()
            .ok_or("funciones de objetos")?
            .to_string;
        let pointer = types::I64;
        let mut context = self.module.make_context();
        context
            .func
            .signature
            .params
            .extend((0..3).map(|_| AbiParam::new(pointer)));
        context.func.signature.returns.push(AbiParam::new(pointer));
        context.func.name = UserFuncName::user(0, id.as_u32());
        let own = self.module.declare_func_in_func(id, &mut context.func);
        let snapshot = self.snapshot_function()?;
        let snapshot = self
            .module
            .declare_func_in_func(snapshot, &mut context.func);
        let depth = self.module.declare_data(
            "pumpkin_aot_string_depth",
            // The server keeps it aside with the call depth: see `general_runtime::yield_to_others`.
            cranelift_module::Linkage::Export,
            true,
            false,
        )?;
        let mut description = cranelift_module::DataDescription::new();
        description.define_zeroinit(8);
        self.module.define_data(depth, &description)?;
        let depth = self.module.declare_data_in_func(depth, &mut context.func);
        let mut targets: Vec<(i64, Option<cranelift_codegen::ir::FuncRef>)> = Vec::new();
        for (class, &class_id) in &plain.ids {
            if let Some(key) = plain.resolve(class, TO_STRING.0, TO_STRING.1) {
                let reference = ids.get(&key).map(|(function, ..)| {
                    self.module
                        .declare_func_in_func(*function, &mut context.func)
                });
                targets.push((class_id, reference));
            }
        }
        // Exceptions without their own `toString`; one that overrides `getMessage` stays out,
        // since `Throwable.toString` calls it.
        let throwables: Vec<(i64, String, bool)> = plain
            .ids
            .iter()
            .filter(|(class, _)| {
                plain.is_a(class, "java/lang/Throwable")
                    && plain.resolve(class, TO_STRING.0, TO_STRING.1).is_none()
            })
            .map(|(class, &class_id)| {
                let own_message = plain
                    .resolve(class, "getMessage", "()Ljava/lang/String;")
                    .is_some();
                (class_id, class.replace('/', "."), own_message)
            })
            .collect();
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let (this, status, arena) = (params[0], params[1], params[2]);
        let class = b.ins().load(types::I64, MemFlagsData::new(), this, 0);
        let mut switch = cranelift_frontend::Switch::new();
        let fallback = b.create_block();
        let mut case = |b: &mut FunctionBuilder<'_>, class_id: i64| {
            let block = b.create_block();
            switch.set_entry(class_id as u128, block);
            block
        };
        let string_block = case(&mut b, self.string_id);
        let builder_block = case(&mut b, plain.ids[super::strings::STRING_BUILDER]);
        let box_blocks: Vec<_> = BOXES
            .into_iter()
            .map(|kind| (kind, case(&mut b, self.box_ids[&kind])))
            .collect();
        let cases: Vec<_> = targets
            .iter()
            .map(|&(class_id, target)| (case(&mut b, class_id), target))
            .collect();
        let list_block = case(&mut b, plain.ids[super::collections::ARRAY_LIST]);
        let view_blocks: Vec<_> = [super::maps::SET_VIEW, super::maps::VALUES_VIEW]
            .into_iter()
            .map(|view| case(&mut b, plain.ids[view]))
            .collect();
        let set_blocks: Vec<_> = [super::maps::HASH_SET, super::maps::LINKED_HASH_SET]
            .into_iter()
            .map(|set| case(&mut b, plain.ids[set]))
            .collect();
        let map_blocks: Vec<_> = [
            super::maps::HASH_MAP,
            super::maps::LINKED_HASH_MAP,
            super::maps::TREE_MAP,
        ]
        .into_iter()
        .map(|map| case(&mut b, plain.ids[map]))
        .collect();
        let node_block = case(&mut b, plain.ids[super::maps::NODE]);
        // A server object's text is the server's.
        let foreign_text = plain
            .host_slots
            .get(&(
                "java/lang/Object".to_owned(),
                "toString".to_owned(),
                "()Ljava/lang/String;".to_owned(),
            ))
            .copied()
            .zip(plain.ids.get(super::host::FOREIGN).copied())
            .map(|(slot, id)| (slot, case(&mut b, id)));
        let throwable_blocks: Vec<_> = throwables
            .iter()
            .map(|(class_id, name, own_message)| (case(&mut b, *class_id), name, *own_message))
            .collect();
        // The JDK's other lists print as `ArrayList` does.
        for list in super::collections::OTHER_LISTS {
            switch.set_entry(plain.ids[list] as u128, list_block);
        }
        // `Object.toString` of a class of the JAR: an arbitrary hash in the JVM too. A library
        // class the frontend models may have a text of its own there, so it stays reported.
        // shortcut: prints `java.lang.Object`, not the class, and the hash in decimal; name the
        // class when a mod shows or parses it.
        let plain_block = b.create_block();
        for (class, &class_id) in &plain.ids {
            if plain.concrete.contains(class)
                && class != super::host::FOREIGN
                && !["java/", "com/google/", "it/unimi/", "pumpkin/library/"].iter().any(|library| class.starts_with(library))
                && plain.resolve(class, TO_STRING.0, TO_STRING.1).is_none()
                && !plain.is_a(class, "java/lang/Throwable")
            {
                switch.set_entry(class_id as u128, plain_block);
            }
        }
        // Before the switch, in a block every case follows.
        let site = self.barrier_site(&mut b, -200101)?;
        switch.emit(&mut b, class, fallback);
        // The text of an object no case prints: the site names its class, as -(1000000 + id).
        let unsupported = |b: &mut FunctionBuilder<'_>| {
            if let Some((address, _)) = site {
                let code = b.ins().iadd_imm_s(class, 1_000_000);
                let code = b.ins().ineg(code);
                b.ins().store(MemFlagsData::new(), code, address, 0);
            }
            let code = b.ins().iconst(types::I32, super::unsupported_code());
            b.ins().store(MemFlagsData::new(), code, status, 0);
            let zero = b.ins().iconst(types::I64, 0);
            b.ins().return_(&[zero]);
        };
        b.switch_to_block(string_block);
        b.ins().return_(&[this]);
        if let Some((slot, block)) = foreign_text {
            b.switch_to_block(block);
            let text = self.host_word(&mut b, slot, this, &[], &[], status, arena)?;
            b.ins().return_(&[text]);
        }
        b.switch_to_block(builder_block);
        let mut stack = vec![this];
        self.builder_call(
            &mut b,
            BuilderCall::ToString,
            &mut stack,
            status,
            arena,
            Kind::Long,
        )?;
        b.ins().return_(&[stack[0]]);
        for (kind, block) in box_blocks {
            b.switch_to_block(block);
            let value = b
                .ins()
                .load(kind.kind().ty(), MemFlagsData::new(), this, OBJECT_HEADER);
            let piece = match kind {
                BoxType::Long => Piece::Long,
                BoxType::Character => Piece::Char,
                BoxType::Boolean => Piece::Boolean,
                BoxType::Float => Piece::Float,
                BoxType::Double => Piece::Double,
                BoxType::Byte | BoxType::Short | BoxType::Integer => Piece::Int,
            };
            let mut stack = vec![value];
            self.concat(&mut b, &[piece], &mut stack, status, arena, Kind::Long)?;
            b.ins().return_(&[stack[0]]);
        }
        for (block, target) in cases {
            b.switch_to_block(block);
            match target {
                Some(target) => {
                    let found = b.ins().call(target, &[this, status, arena]);
                    let value = b.inst_results(found)[0];
                    b.ins().return_(&[value]);
                }
                None => unsupported(&mut b),
            }
        }
        let text = Text {
            own,
            depth,
            builder: plain.ids[super::strings::STRING_BUILDER],
            status,
            arena,
        };
        // Lists: their own elements.
        b.switch_to_block(list_block);
        let string = self.render(&mut b, &text, this, this, ("[", "]", "(this Collection)"))?;
        b.ins().return_(&[string]);
        // A view lists its map's keys, values or entries; a set its map's keys.
        for (index, block) in view_blocks.into_iter().chain(set_blocks).enumerate() {
            b.switch_to_block(block);
            let (map, kind) = super::maps::parts(
                &mut b,
                this,
                [self.map_ids.hash_set, self.map_ids.linked_set],
            );
            let _ = index;
            let found = b.ins().call(snapshot, &[map, kind, status, arena]);
            let list = b.inst_results(found)[0];
            super::propagate(&mut b, status, Kind::Long);
            let string = self.render(&mut b, &text, list, this, ("[", "]", "(this Collection)"))?;
            b.ins().return_(&[string]);
        }
        for block in map_blocks {
            b.switch_to_block(block);
            let entries = b.ins().iconst(types::I64, super::maps::ENTRIES);
            let found = b.ins().call(snapshot, &[this, entries, status, arena]);
            let list = b.inst_results(found)[0];
            super::propagate(&mut b, status, Kind::Long);
            let string = self.render(&mut b, &text, list, this, ("{", "}", "(this Map)"))?;
            b.ins().return_(&[string]);
        }
        // `HashMap.Node.toString`: `key=value`.
        b.switch_to_block(node_block);
        let sb = self.new_builder(&mut b, plain, status, arena)?;
        let key = b
            .ins()
            .load(types::I64, MemFlagsData::new(), this, super::maps::KEY);
        let key = self.element(&mut b, &text, key, this, "(this Map)")?;
        self.append(&mut b, sb, key, status, arena)?;
        let equals = self.literal(&mut b, &"=".encode_utf16().collect::<Vec<_>>())?;
        self.append(&mut b, sb, equals, status, arena)?;
        let value = b
            .ins()
            .load(types::I64, MemFlagsData::new(), this, super::maps::VALUE);
        let value = self.element(&mut b, &text, value, this, "(this Map)")?;
        self.append(&mut b, sb, value, status, arena)?;
        let mut stack = vec![sb];
        self.builder_call(
            &mut b,
            BuilderCall::ToString,
            &mut stack,
            status,
            arena,
            Kind::Long,
        )?;
        b.ins().return_(&[stack[0]]);
        // `Throwable.toString`: the class name, then `: ` and the message when there is one.
        for (block, name, own_message) in throwable_blocks {
            b.switch_to_block(block);
            if own_message {
                unsupported(&mut b);
                continue;
            }
            let name = self.literal(&mut b, &name.encode_utf16().collect::<Vec<_>>())?;
            let message = b.ins().load(
                types::I64,
                MemFlagsData::new(),
                this,
                super::exceptions::MESSAGE,
            );
            let from_jvm =
                b.ins()
                    .icmp_imm_s(IntCC::Equal, message, super::exceptions::JVM_MESSAGE);
            let unknown = b.create_block();
            let known = b.create_block();
            b.ins().brif(from_jvm, unknown, &[], known, &[]);
            b.switch_to_block(unknown);
            unsupported(&mut b);
            b.switch_to_block(known);
            let with = b.create_block();
            let without = b.create_block();
            b.ins().brif(message, with, &[], without, &[]);
            b.switch_to_block(without);
            b.ins().return_(&[name]);
            b.switch_to_block(with);
            let sb = self.new_builder(&mut b, plain, status, arena)?;
            self.append(&mut b, sb, name, status, arena)?;
            let colon = self.literal(&mut b, &": ".encode_utf16().collect::<Vec<_>>())?;
            self.append(&mut b, sb, colon, status, arena)?;
            self.append(&mut b, sb, message, status, arena)?;
            let mut stack = vec![sb];
            self.builder_call(
                &mut b,
                BuilderCall::ToString,
                &mut stack,
                status,
                arena,
                Kind::Long,
            )?;
            b.ins().return_(&[stack[0]]);
        }
        b.switch_to_block(plain_block);
        let mut stack = vec![identity_hash(&mut b, this)];
        let name = "java.lang.Object@".encode_utf16().collect();
        self.concat(&mut b, &[Piece::Text(name), Piece::Int], &mut stack, status, arena, Kind::Long)?;
        b.ins().return_(&[stack[0]]);
        b.switch_to_block(fallback);
        unsupported(&mut b);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(())
    }

    /// `fn(receiver, arguments…, status, arena) -> i64` calling `interface.name` on a receiver
    /// of any class implementing it, lambdas included. A class whose method did not compile
    /// reports `UNSUPPORTED`; the caller checks the receiver for null.
    pub(super) fn interface_helper(
        &mut self,
        plain: &Plain,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
        (interface, name, descriptor): (&str, &str, &str),
        arguments: usize,
    ) -> Result<FuncId> {
        let pointer = types::I64;
        let mut context = self.module.make_context();
        context
            .func
            .signature
            .params
            .extend((0..arguments + 3).map(|_| AbiParam::new(pointer)));
        context.func.signature.returns.push(AbiParam::new(pointer));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)?;
        context.func.name = UserFuncName::user(0, id.as_u32());
        let mut targets: Vec<(i64, Option<cranelift_codegen::ir::FuncRef>)> = Vec::new();
        for class in &plain.concrete {
            if !plain.is_a(class, interface) {
                continue;
            }
            let reference = plain
                .resolve(class, name, descriptor)
                .and_then(|key| ids.get(&key))
                .map(|(function, ..)| {
                    self.module
                        .declare_func_in_func(*function, &mut context.func)
                });
            targets.push((plain.ids[class], reference));
        }
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let (status, arena) = (params[arguments + 1], params[arguments + 2]);
        let class = b.ins().load(types::I64, MemFlagsData::new(), params[0], 0);
        let mut switch = cranelift_frontend::Switch::new();
        let fallback = b.create_block();
        let cases: Vec<_> = targets
            .iter()
            .map(|&(class_id, target)| {
                let block = b.create_block();
                switch.set_entry(class_id as u128, block);
                (block, target)
            })
            .collect();
        // A server object answers on the server, when the interface's method has a slot there,
        // as a Minecraft enum's `Comparable.compareTo` in a `TreeMap`.
        let foreign = plain
            .host_slots
            .get(&(interface.to_owned(), name.to_owned(), descriptor.to_owned()))
            .copied()
            .and_then(|slot| {
                // An `Object` argument goes to the server as `equals`'s does.
                let types = plain.object_wire_types();
                let (wires, _) = super::host::wires(descriptor, types)?;
                let block = b.create_block();
                switch.set_entry(plain.ids[super::host::FOREIGN] as u128, block);
                Some((slot, wires, block))
            });
        // Before the switch, in a block every case follows.
        let site = self.barrier_site(&mut b, -200102)?;
        switch.emit(&mut b, class, fallback);
        if let Some((slot, wires, block)) = foreign {
            b.switch_to_block(block);
            let answer =
                self.host_word(&mut b, slot, params[0], &wires, &params[1..=arguments], status, arena)?;
            b.ins().return_(&[answer]);
        }
        let unsupported = |b: &mut FunctionBuilder<'_>| {
            if let Some((address, code)) = site {
                let code = b.ins().iconst(types::I64, code);
                b.ins().store(MemFlagsData::new(), code, address, 0);
            }
            let code = b.ins().iconst(types::I32, super::unsupported_code());
            b.ins().store(MemFlagsData::new(), code, status, 0);
            let zero = b.ins().iconst(types::I64, 0);
            b.ins().return_(&[zero]);
        };
        for (block, target) in cases {
            b.switch_to_block(block);
            match target {
                Some(target) => {
                    let mut values = params[..=arguments].to_vec();
                    values.extend([status, arena]);
                    let found = b.ins().call(target, &values);
                    let value = b.inst_results(found)[0];
                    // An `int` result, as `compare` returns, widens to the helper's word.
                    let value = if b.func.dfg.value_type(value) == types::I32 {
                        b.ins().sextend(types::I64, value)
                    } else {
                        value
                    };
                    b.ins().return_(&[value]);
                }
                None => unsupported(&mut b),
            }
        }
        b.switch_to_block(fallback);
        unsupported(&mut b);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }

    fn new_builder(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        plain: &Plain,
        status: Value,
        arena: Value,
    ) -> Result<Value> {
        let size = b
            .ins()
            .iconst(types::I64, i64::from(super::strings::BUILDER_BYTES));
        let sb = super::allocate(b, arena, status, Kind::Long, size);
        let id = b
            .ins()
            .iconst(types::I64, plain.ids[super::strings::STRING_BUILDER]);
        b.ins().store(MemFlagsData::new(), id, sb, 0);
        let mut stack = vec![sb];
        self.builder_call(
            b,
            super::strings::BuilderCall::Init,
            &mut stack,
            status,
            arena,
            Kind::Long,
        )?;
        Ok(sb)
    }

    fn append(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        sb: Value,
        string: Value,
        status: Value,
        arena: Value,
    ) -> Result<()> {
        let mut stack = vec![sb, string];
        self.builder_call(
            b,
            super::strings::BuilderCall::AppendString,
            &mut stack,
            status,
            arena,
            Kind::Long,
        )
    }

    /// `String.valueOf(element)`, with `self_text` for the container itself.
    fn element(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        text: &Text,
        element: Value,
        container: Value,
        self_text: &str,
    ) -> Result<Value> {
        let itself = self.literal(b, &self_text.encode_utf16().collect::<Vec<_>>())?;
        let null = self.literal(b, &"null".encode_utf16().collect::<Vec<_>>())?;
        let joined = b.create_block();
        let result = b.append_block_param(joined, types::I64);
        let other = b.create_block();
        let present = b.create_block();
        let same = b.ins().icmp(IntCC::Equal, element, container);
        b.ins().brif(same, joined, &[itself.into()], other, &[]);
        b.switch_to_block(other);
        b.ins().brif(element, present, &[], joined, &[null.into()]);
        b.switch_to_block(present);
        // Each nesting counts against `MAX_DEPTH`.
        let depth = b.ins().symbol_value(types::I64, text.depth);
        let level = b.ins().load(types::I64, MemFlagsData::new(), depth, 0);
        let deep = b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, level, MAX_DEPTH);
        let refuse = b.create_block();
        let descend = b.create_block();
        b.ins().brif(deep, refuse, &[], descend, &[]);
        b.switch_to_block(refuse);
        let code = b.ins().iconst(types::I32, super::unsupported_code());
        self.mark_unsupported(b, -200010)?;
        b.ins().store(MemFlagsData::new(), code, text.status, 0);
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().return_(&[zero]);
        b.switch_to_block(descend);
        let deeper = b.ins().iadd_imm_s(level, 1);
        b.ins().store(MemFlagsData::new(), deeper, depth, 0);
        let found = b.ins().call(text.own, &[element, text.status, text.arena]);
        let string = b.inst_results(found)[0];
        b.ins().store(MemFlagsData::new(), level, depth, 0);
        super::propagate(b, text.status, Kind::Long);
        b.ins().jump(joined, &[string.into()]);
        b.switch_to_block(joined);
        Ok(result)
    }

    /// `AbstractCollection.toString` over a list's elements.
    fn render(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        text: &Text,
        list: Value,
        container: Value,
        (open, close, self_text): (&str, &str, &str),
    ) -> Result<Value> {
        use super::collections::{ELEMENTS, SIZE, slot};
        let size = b
            .ins()
            .iconst(types::I64, i64::from(super::strings::BUILDER_BYTES));
        let sb = super::allocate(b, text.arena, text.status, Kind::Long, size);
        let id = b.ins().iconst(types::I64, text.builder);
        b.ins().store(MemFlagsData::new(), id, sb, 0);
        let mut stack = vec![sb];
        self.builder_call(
            b,
            super::strings::BuilderCall::Init,
            &mut stack,
            text.status,
            text.arena,
            Kind::Long,
        )?;
        let opening = self.literal(b, &open.encode_utf16().collect::<Vec<_>>())?;
        self.append(b, sb, opening, text.status, text.arena)?;
        let count = b.ins().load(types::I64, MemFlagsData::new(), list, SIZE);
        let elements = b
            .ins()
            .load(types::I64, MemFlagsData::new(), list, ELEMENTS);
        let head = b.create_block();
        let index = b.append_block_param(head, types::I64);
        let body = b.create_block();
        let done = b.create_block();
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().jump(head, &[zero.into()]);
        b.switch_to_block(head);
        let more = b.ins().icmp(IntCC::SignedLessThan, index, count);
        b.ins().brif(more, body, &[], done, &[]);
        b.switch_to_block(body);
        let separated = b.create_block();
        let first = b.ins().icmp_imm_s(IntCC::Equal, index, 0);
        let separate = b.create_block();
        b.ins().brif(first, separated, &[], separate, &[]);
        b.switch_to_block(separate);
        let comma = self.literal(b, &", ".encode_utf16().collect::<Vec<_>>())?;
        self.append(b, sb, comma, text.status, text.arena)?;
        b.ins().jump(separated, &[]);
        b.switch_to_block(separated);
        let at = slot(b, elements, index);
        let element = b.ins().load(types::I64, MemFlagsData::new(), at, 0);
        let string = self.element(b, text, element, container, self_text)?;
        self.append(b, sb, string, text.status, text.arena)?;
        let next = b.ins().iadd_imm_s(index, 1);
        b.ins().jump(head, &[next.into()]);
        b.switch_to_block(done);
        let closing = self.literal(b, &close.encode_utf16().collect::<Vec<_>>())?;
        self.append(b, sb, closing, text.status, text.arena)?;
        let mut stack = vec![sb];
        self.builder_call(
            b,
            super::strings::BuilderCall::ToString,
            &mut stack,
            text.status,
            text.arena,
            Kind::Long,
        )?;
        Ok(stack[0])
    }

    fn object_helper(
        &mut self,
        plain: &Plain,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
        call: ObjectCall,
    ) -> Result<FuncId> {
        let pointer = types::I64;
        let mut context = self.module.make_context();
        let signature = &mut context.func.signature;
        let arguments = if call == ObjectCall::Equals { 2 } else { 1 };
        signature
            .params
            .extend((0..arguments + 2).map(|_| AbiParam::new(pointer)));
        signature.returns.push(AbiParam::new(types::I32));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)?;
        context.func.name = UserFuncName::user(0, id.as_u32());
        let string_helper = {
            let helpers = self.helpers.as_ref().ok_or("funciones de cadenas")?;
            if call == ObjectCall::Equals {
                helpers.equals
            } else {
                helpers.hash
            }
        };
        let string_helper = self
            .module
            .declare_func_in_func(string_helper, &mut context.func);
        // Each class's own override, when it compiled; `None` when it did not.
        let mut targets: Vec<(i64, Option<cranelift_codegen::ir::FuncRef>)> = Vec::new();
        let (name, descriptor) = call.method();
        for (class, &class_id) in &plain.ids {
            if let Some(key) = plain.resolve(class, name, descriptor) {
                let reference = ids.get(&key).map(|(function, ..)| {
                    self.module
                        .declare_func_in_func(*function, &mut context.func)
                });
                targets.push((class_id, reference));
            }
        }
        let lookup_helper = |method: &str, sig: &str, module: &mut cranelift_object::ObjectModule, func: &mut cranelift_codegen::ir::Function| {
            let key = ("pumpkin/library/Lists".to_owned(), method.to_owned(), sig.to_owned());
            ids.get(&key)
                .map(|(function, ..)| module.declare_func_in_func(*function, func))
        };
        let (list_fn, set_fn, map_fn, entry_fn) = if call == ObjectCall::Equals {
            (
                lookup_helper("listEquals", "(Ljava/util/List;Ljava/lang/Object;)Z", self.module, &mut context.func),
                lookup_helper("setEquals", "(Ljava/util/Set;Ljava/lang/Object;)Z", self.module, &mut context.func),
                lookup_helper("mapEquals", "(Ljava/util/Map;Ljava/lang/Object;)Z", self.module, &mut context.func),
                lookup_helper("entryEquals", "(Ljava/util/Map$Entry;Ljava/lang/Object;)Z", self.module, &mut context.func),
            )
        } else {
            (
                lookup_helper("listHashCode", "(Ljava/util/List;)I", self.module, &mut context.func),
                lookup_helper("setHashCode", "(Ljava/util/Set;)I", self.module, &mut context.func),
                lookup_helper("mapHashCode", "(Ljava/util/Map;)I", self.module, &mut context.func),
                lookup_helper("entryHashCode", "(Ljava/util/Map$Entry;)I", self.module, &mut context.func),
            )
        };
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let this = params[0];
        let other = (call == ObjectCall::Equals).then(|| params[1]);
        let (status, arena) = (params[arguments], params[arguments + 1]);
        let class = b.ins().load(types::I64, MemFlagsData::new(), this, 0);
        let mut switch = cranelift_frontend::Switch::new();
        let fallback = b.create_block();
        let mut cases = Vec::new();
        let mut case = |b: &mut FunctionBuilder<'_>, class_id: i64| {
            let block = b.create_block();
            switch.set_entry(class_id as u128, block);
            block
        };
        let string_block = case(&mut b, self.string_id);
        let box_blocks: Vec<_> = BOXES
            .into_iter()
            .map(|kind| (kind, case(&mut b, self.box_ids[&kind])))
            .collect();
        for &(class_id, target) in &targets {
            cases.push((case(&mut b, class_id), target));
        }
        // Lists, sets, maps and entries compare and hash their contents via `Lists`;
        // `VALUES_VIEW` keeps fallback identity semantics as `AbstractCollection`.
        for class in [super::collections::ARRAY_LIST]
            .into_iter()
            .chain(super::collections::OTHER_LISTS)
        {
            cases.push((case(&mut b, plain.ids[class]), list_fn));
        }
        for class in [
            super::maps::HASH_SET,
            super::maps::LINKED_HASH_SET,
            super::maps::SET_VIEW,
        ] {
            cases.push((case(&mut b, plain.ids[class]), set_fn));
        }
        for class in [
            super::maps::HASH_MAP,
            super::maps::LINKED_HASH_MAP,
            super::maps::TREE_MAP,
        ] {
            cases.push((case(&mut b, plain.ids[class]), map_fn));
        }
        cases.push((case(&mut b, plain.ids[super::maps::NODE]), entry_fn));
        // A server object answers on the server, when it has the slot; else it is unsupported.
        let (name, descriptor) = call.method();
        let foreign_slot = plain
            .host_slots
            .get(&("java/lang/Object".to_owned(), name.to_owned(), descriptor.to_owned()))
            .copied();
        let foreign_block = case(&mut b, plain.ids[super::host::FOREIGN]);
        if foreign_slot.is_none() {
            cases.push((foreign_block, None));
        }
        switch.emit(&mut b, class, fallback);
        b.switch_to_block(string_block);
        let value = if let Some(other) = other {
            let found = b.ins().call(string_helper, &[this, other]);
            b.inst_results(found)[0]
        } else {
            let chars = b
                .ins()
                .load(types::I64, MemFlagsData::new(), this, OBJECT_HEADER);
            let found = b.ins().call(string_helper, &[chars]);
            b.inst_results(found)[0]
        };
        b.ins().return_(&[value]);
        for (kind, block) in box_blocks {
            b.switch_to_block(block);
            let value = match other {
                Some(other) => box_equals(&mut b, kind, this, other, self.box_ids[&kind]),
                None => box_hash(&mut b, kind, this),
            };
            b.ins().return_(&[value]);
        }
        let unsupported = |b: &mut FunctionBuilder<'_>| {
            let code = b.ins().iconst(types::I32, super::unsupported_code());
            b.ins().store(MemFlagsData::new(), code, status, 0);
            let zero = b.ins().iconst(types::I32, 0);
            b.ins().return_(&[zero]);
        };
        if let Some(slot) = foreign_slot {
            b.switch_to_block(foreign_block);
            // Itself, or the hash the server left in the wrapper (`general_runtime::keep_hash`).
            let known = b.create_block();
            let ask = b.create_block();
            let answer = b.append_block_param(known, types::I32);
            let (found, value) = if let Some(other) = other {
                let same = b.ins().icmp(IntCC::Equal, this, other);
                (same, b.ins().uextend(types::I32, same))
            } else {
                let kept = b.ins().load(types::I64, MemFlagsData::new(), this, super::host::KEPT_HASH);
                (kept, b.ins().ireduce(types::I32, kept))
            };
            b.ins().brif(found, known, &[value.into()], ask, &[]);
            b.switch_to_block(known);
            b.ins().return_(&[answer]);
            b.switch_to_block(ask);
            let values: Vec<Value> = other.into_iter().collect();
            let wires = vec![super::host::Wire::Foreign; values.len()];
            let answer = self.host_word(&mut b, slot, this, &wires, &values, status, arena)?;
            let answer = b.ins().ireduce(types::I32, answer);
            b.ins().return_(&[answer]);
        }
        for (block, target) in cases {
            b.switch_to_block(block);
            match target {
                Some(target) => {
                    let mut values = vec![this];
                    values.extend(other);
                    values.extend([status, arena]);
                    let found = b.ins().call(target, &values);
                    let value = b.inst_results(found)[0];
                    b.ins().return_(&[value]);
                }
                None => unsupported(&mut b),
            }
        }
        b.switch_to_block(fallback);
        match other {
            Some(other) => {
                let same =
                    b.ins()
                        .icmp(cranelift_codegen::ir::condcodes::IntCC::Equal, this, other);
                let same = b.ins().uextend(types::I32, same);
                b.ins().return_(&[same]);
            }
            // An object without its own `hashCode`, as the keys of a hashed map or a record's
            // component: an identity hash from its address, the same for the object while it
            // lives. The JVM's is arbitrary as well, so only a method that returns it differs.
            None => {
                let hash = identity_hash(&mut b, this);
                b.ins().return_(&[hash]);
            }
        }
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }

    pub(super) fn object_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: ObjectCall,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let mut values = stack.split_off(stack.len() - call.signature().0.len() - 1);
        super::null_check(b, status, result, values[0]);
        let helpers = self.object_helpers.as_ref().ok_or("funciones de objetos")?;
        let helper = match call {
            ObjectCall::Equals => helpers.equals,
            ObjectCall::HashCode => helpers.hash,
            ObjectCall::ToString => helpers.to_string,
        };
        let helper = self.module.declare_func_in_func(helper, b.func);
        values.extend([status, arena]);
        let found = b.ins().call(helper, &values);
        let value = b.inst_results(found)[0];
        super::propagate(b, status, result);
        stack.push(value);
        Ok(())
    }

    pub(super) fn objects_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: ObjectsCall,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let values = stack.split_off(stack.len() - call.signature().0.len());
        let helpers = self.object_helpers.as_ref().ok_or("funciones de objetos")?;
        let (equals, hash) = (helpers.equals, helpers.hash);
        let equals = self.module.declare_func_in_func(equals, b.func);
        let hash = self.module.declare_func_in_func(hash, b.func);
        // `hashCode` of a possibly null object, as an `int`.
        let hash_of = |b: &mut FunctionBuilder<'_>, object: Value| {
            let present = b.create_block();
            let joined = b.create_block();
            let value = b.append_block_param(joined, types::I32);
            let zero = b.ins().iconst(types::I32, 0);
            b.ins().brif(object, present, &[], joined, &[zero.into()]);
            b.switch_to_block(present);
            let found = b.ins().call(hash, &[object, status, arena]);
            let code = b.inst_results(found)[0];
            let code = if b.func.dfg.value_type(code) == types::I32 {
                code
            } else {
                b.ins().ireduce(types::I32, code)
            };
            b.ins().jump(joined, &[code.into()]);
            b.switch_to_block(joined);
            value
        };
        let value = match call {
            ObjectsCall::RequireNonNull | ObjectsCall::RequireNonNullMessage => {
                super::null_check(b, status, result, values[0]);
                values[0]
            }
            ObjectsCall::CheckNotNull | ObjectsCall::CheckNotNullMessage => {
                super::null_check(b, status, result, values[0]);
                return Ok(());
            }
            ObjectsCall::Equals => {
                // `a == b || (a != null && a.equals(b))`.
                let (a, other) = (values[0], values[1]);
                let joined = b.create_block();
                let value = b.append_block_param(joined, types::I32);
                let different = b.create_block();
                let present = b.create_block();
                let one = b.ins().iconst(types::I32, 1);
                let zero = b.ins().iconst(types::I32, 0);
                let same = b.ins().icmp(IntCC::Equal, a, other);
                b.ins().brif(same, joined, &[one.into()], different, &[]);
                b.switch_to_block(different);
                b.ins().brif(a, present, &[], joined, &[zero.into()]);
                b.switch_to_block(present);
                let found = b.ins().call(equals, &[a, other, status, arena]);
                let equal = b.inst_results(found)[0];
                let equal = if b.func.dfg.value_type(equal) == types::I32 {
                    equal
                } else {
                    b.ins().ireduce(types::I32, equal)
                };
                b.ins().jump(joined, &[equal.into()]);
                b.switch_to_block(joined);
                super::propagate(b, status, result);
                value
            }
            ObjectsCall::IsNull | ObjectsCall::NonNull => {
                let condition = if call == ObjectsCall::IsNull {
                    IntCC::Equal
                } else {
                    IntCC::NotEqual
                };
                let null = b.ins().icmp_imm(condition, values[0], 0);
                b.ins().uextend(types::I32, null)
            }
            ObjectsCall::HashCode => {
                let value = hash_of(b, values[0]);
                super::propagate(b, status, result);
                value
            }
            ObjectsCall::Hash => {
                // `Arrays.hashCode`: 0 for null, else `31 * h + hashCode(e)` from 1.
                let array = values[0];
                let joined = b.create_block();
                let value = b.append_block_param(joined, types::I32);
                let present = b.create_block();
                let zero = b.ins().iconst(types::I32, 0);
                b.ins().brif(array, present, &[], joined, &[zero.into()]);
                b.switch_to_block(present);
                let length = b.ins().load(types::I32, MemFlagsData::new(), array, 0);
                let length = b.ins().sextend(types::I64, length);
                let head = b.create_block();
                let index = b.append_block_param(head, types::I64);
                let code = b.append_block_param(head, types::I32);
                let body = b.create_block();
                let start = b.ins().iconst(types::I64, 0);
                let one = b.ins().iconst(types::I32, 1);
                b.ins().jump(head, &[start.into(), one.into()]);
                b.switch_to_block(head);
                let more = b.ins().icmp(IntCC::SignedLessThan, index, length);
                b.ins().brif(more, body, &[], joined, &[code.into()]);
                b.switch_to_block(body);
                let offset = b.ins().imul_imm_s(index, 8);
                let offset = b.ins().iadd_imm_s(offset, i64::from(super::ARRAY_HEADER));
                let at = b.ins().iadd(array, offset);
                let element = b.ins().load(types::I64, MemFlagsData::new(), at, 0);
                let element_code = hash_of(b, element);
                super::propagate(b, status, result);
                let scaled = b.ins().imul_imm_s(code, 31);
                let next_code = b.ins().iadd(scaled, element_code);
                let next = b.ins().iadd_imm_s(index, 1);
                b.ins().jump(head, &[next.into(), next_code.into()]);
                b.switch_to_block(joined);
                value
            }
        };
        stack.push(value);
        Ok(())
    }
}

/// `java.lang.Class`: one object per class in module data, `[Class id, class id]`, so
/// `getClass()` and `Foo.class` give the same object and `==` holds as in Java.
pub(super) const CLASS: &str = "java/lang/Class";
/// JDK classes and interfaces with a `Class` object of their own, as Gson's model compares
/// types with them (`List.class`, `Map.class`…) and the bindings name them in generic types.
pub(super) const JDK_CLASS_OBJECTS: [&str; 29] = [
    "java/lang/Object",
    "java/lang/String",
    "java/lang/Number",
    "java/lang/Integer",
    "java/lang/Long",
    "java/lang/Double",
    "java/lang/Float",
    "java/lang/Boolean",
    "java/lang/Short",
    "java/lang/Byte",
    "java/lang/Character",
    "java/lang/Iterable",
    "java/util/Collection",
    "java/util/List",
    "java/util/Set",
    "java/util/HashSet",
    "java/util/LinkedHashSet",
    "java/util/TreeSet",
    "java/util/EnumSet",
    "java/util/Map",
    "java/util/HashMap",
    "java/util/LinkedHashMap",
    "java/util/TreeMap",
    "java/util/EnumMap",
    "java/util/concurrent/ConcurrentHashMap",
    "java/util/ArrayDeque",
    "java/util/UUID",
    "java/util/ArrayList",
    "java/awt/Color",
];
pub(super) const CLASS_BYTES: i32 = 16;
/// Objects that stand for several JDK classes (a node is a `HashMap` or a `TreeMap` entry, a
/// view a key or entry set, an iterator a list's or a map's), or for none: no `Class`.
const SHARED: [&str; 5] = [
    super::maps::NODE,
    super::maps::SET_VIEW,
    super::maps::VALUES_VIEW,
    super::collections::ITERATOR,
    super::host::FOREIGN,
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ClassCall {
    Of,
    Name,
    SimpleName,
    CanonicalName,
    /// `desiredAssertionStatus`: the module runs as a JVM without `-ea` does, so `false`.
    AssertionStatus,
    IsPrimitive,
    IsAnonymous,
    IsLocal,
    IsArray,
    ComponentType,
    Superclass,
    IsInterface,
    IsEnum,
    IsSynthetic,
}

const FLAG_PRIMITIVE: u8 = 1 << 0;
const FLAG_ANONYMOUS: u8 = 1 << 1;
const FLAG_LOCAL: u8 = 1 << 2;
const FLAG_INTERFACE: u8 = 1 << 3;
const FLAG_ENUM: u8 = 1 << 4;
const FLAG_SYNTHETIC: u8 = 1 << 5;

#[derive(Default)]
pub(super) struct ClassMeta {
    pub(super) simple: Option<String>,
    pub(super) superclass: Option<String>,
    pub(super) enclosing: bool,
    pub(super) is_interface: bool,
    pub(super) is_enum: bool,
    pub(super) is_synthetic: bool,
}

pub(super) fn class_call(member: &MemberRef<'_>) -> Option<ClassCall> {
    match (
        member.class_name.as_ref(),
        member.name_and_type.name.as_ref(),
        member.name_and_type.descriptor.as_ref(),
    ) {
        (_, "getClass", "()Ljava/lang/Class;") => Some(ClassCall::Of),
        (CLASS, "getName", "()Ljava/lang/String;") => Some(ClassCall::Name),
        (CLASS, "getSimpleName", "()Ljava/lang/String;") => Some(ClassCall::SimpleName),
        (CLASS, "getCanonicalName", "()Ljava/lang/String;") => Some(ClassCall::CanonicalName),
        (CLASS, "desiredAssertionStatus", "()Z") => Some(ClassCall::AssertionStatus),
        (CLASS, "isPrimitive", "()Z") => Some(ClassCall::IsPrimitive),
        (CLASS, "isAnonymousClass", "()Z") => Some(ClassCall::IsAnonymous),
        (CLASS, "isLocalClass", "()Z") => Some(ClassCall::IsLocal),
        (CLASS, "isArray", "()Z") => Some(ClassCall::IsArray),
        (CLASS, "getComponentType", "()Ljava/lang/Class;") => Some(ClassCall::ComponentType),
        (CLASS, "getSuperclass", "()Ljava/lang/Class;") => Some(ClassCall::Superclass),
        (CLASS, "isInterface", "()Z") => Some(ClassCall::IsInterface),
        (CLASS, "isEnum", "()Z") => Some(ClassCall::IsEnum),
        (CLASS, "isSynthetic", "()Z") => Some(ClassCall::IsSynthetic),
        _ => None,
    }
}

/// Whether `Foo.class` has an object here.
pub(super) fn class_literal(name: &str, plain: &Plain) -> bool {
    plain.ids.contains_key(name) && !SHARED.contains(&name)
}

/// The class table, `getClass(object, status)` and `name(class, mode, status)`.
pub(super) struct ClassHelpers {
    pub(super) table: cranelift_module::DataId,
    get_class: FuncId,
    name: FuncId,
    flags: cranelift_module::DataId,
    /// Each class's superclass by id, 0 for none.
    supers: cranelift_module::DataId,
}

impl Emitter<'_> {
    /// `meta` holds `InnerClasses`, `EnclosingMethod`, and access flags for each class.
    pub(super) fn class_helpers(
        &mut self,
        plain: &Plain,
        meta: &HashMap<String, ClassMeta>,
    ) -> Result<ClassHelpers> {
        let count = plain.ids.values().copied().max().unwrap_or(0) + 1;
        let class_id = plain.ids[CLASS];
        let table = self.module.declare_anonymous_data(false, false)?;
        let mut bytes = Vec::with_capacity(16 * count as usize);
        for id in 0..count {
            bytes.extend(class_id.to_le_bytes());
            bytes.extend(id.to_le_bytes());
        }
        let mut description = cranelift_module::DataDescription::new();
        description.define(bytes.into_boxed_slice());
        self.module.define_data(table, &description)?;
        const PRIMITIVES: [&str; 9] = [
            "byte", "short", "int", "long", "float", "double", "boolean", "char", "void",
        ];
        let mut flag_bytes = vec![0_u8; count as usize];
        let shared: Vec<i64> = SHARED.iter().map(|name| plain.ids[*name]).collect();
        // Names of the classes the JVM names the same way: not lambdas, which are hidden.
        let mut names = Vec::new();
        for (name, &id) in &plain.ids {
            let class_meta = meta.get(name);
            let is_anonymous = class_meta.and_then(|m| m.simple.as_deref()) == Some("");
            let is_local = class_meta.is_some_and(|m| m.enclosing) && !is_anonymous;
            let mut bits = 0_u8;
            if PRIMITIVES.contains(&name.as_str()) {
                bits |= FLAG_PRIMITIVE;
            }
            if is_anonymous {
                bits |= FLAG_ANONYMOUS;
            }
            if is_local {
                bits |= FLAG_LOCAL;
            }
            if class_meta.is_some_and(|m| m.is_interface) {
                bits |= FLAG_INTERFACE;
            }
            if class_meta.is_some_and(|m| m.is_enum) {
                bits |= FLAG_ENUM;
            }
            if class_meta.is_some_and(|m| m.is_synthetic) {
                bits |= FLAG_SYNTHETIC;
            }
            if let Some(slot) = flag_bytes.get_mut(id as usize) {
                *slot = bits;
            }
            if SHARED.contains(&name.as_str()) || name.contains("$$Lambda$") {
                continue;
            }
            let full_str = name.replace('/', ".");
            let full: Vec<u16> = full_str.encode_utf16().collect();
            let short = class_meta
                .and_then(|m| m.simple.clone())
                .unwrap_or_else(|| {
                    let tail = name.rsplit('/').next().unwrap_or(name);
                    if name.starts_with("java/") {
                        tail.rsplit('$').next().unwrap_or(tail).to_owned()
                    } else {
                        tail.to_owned()
                    }
                });
            let short: Vec<u16> = short.encode_utf16().collect();
            let canonical = if is_anonymous || is_local {
                None
            } else {
                let canon_u16: Vec<u16> = full_str.replace('$', ".").encode_utf16().collect();
                Some(self.literal_data(&canon_u16)?)
            };
            names.push((
                id,
                self.literal_data(&full)?,
                self.literal_data(&short)?,
                canonical,
            ));
        }
        // One the module does not name, as a server class a mod extends, reads as `Object`.
        let object = plain.ids.get("java/lang/Object").copied().unwrap_or(0);
        let mut super_ids = vec![0_i64; count as usize];
        for (name, &id) in &plain.ids {
            if let Some(slot) = super_ids.get_mut(id as usize)
                && name != "java/lang/Object"
                && meta.get(name).is_none_or(|class| !class.is_interface)
                && !PRIMITIVES.contains(&name.as_str())
            {
                *slot = meta
                    .get(name)
                    .and_then(|class| plain.ids.get(class.superclass.as_ref()?).copied())
                    .unwrap_or(object);
            }
        }
        let supers = self.module.declare_anonymous_data(false, false)?;
        let mut supers_description = cranelift_module::DataDescription::new();
        supers_description.define(super_ids.iter().flat_map(|id| id.to_le_bytes()).collect());
        self.module.define_data(supers, &supers_description)?;
        let flags = self.module.declare_anonymous_data(false, false)?;
        flag_bytes.resize(flag_bytes.len().next_multiple_of(8), 0);
        let mut flags_description = cranelift_module::DataDescription::new();
        flags_description.define(flag_bytes.into_boxed_slice());
        self.module.define_data(flags, &flags_description)?;
        let pointer = types::I64;
        let get_class = {
            let mut context = self.module.make_context();
            context
                .func
                .signature
                .params
                .extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
            context.func.signature.returns.push(AbiParam::new(pointer));
            let id = self
                .module
                .declare_anonymous_function(&context.func.signature)?;
            context.func.name = UserFuncName::user(0, id.as_u32());
            let table = self.module.declare_data_in_func(table, &mut context.func);
            let config = self.module.target_config();
            let mut frontend = FunctionBuilderContext::new();
            let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let (object, status) = (b.block_params(entry)[0], b.block_params(entry)[1]);
            let class = b.ins().load(types::I64, MemFlagsData::new(), object, 0);
            // An array's header is its length and tag, which no class id reaches.
            let low = b.ins().icmp_imm_s(IntCC::SignedLessThan, class, 1);
            let high = b
                .ins()
                .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, class, count);
            let mut bad = b.ins().bor(low, high);
            for &other in &shared {
                let same = b.ins().icmp_imm_s(IntCC::Equal, class, other);
                bad = b.ins().bor(bad, same);
            }
            let refuse = b.create_block();
            let known = b.create_block();
            b.ins().brif(bad, refuse, &[], known, &[]);
            b.switch_to_block(refuse);
            let code = b.ins().iconst(types::I32, super::unsupported_code());
            self.mark_unsupported(&mut b, -200012)?;
            b.ins().store(MemFlagsData::new(), code, status, 0);
            let zero = b.ins().iconst(types::I64, 0);
            b.ins().return_(&[zero]);
            b.switch_to_block(known);
            let base = b.ins().symbol_value(types::I64, table);
            let offset = b.ins().imul_imm_s(class, i64::from(CLASS_BYTES));
            let address = b.ins().iadd(base, offset);
            b.ins().return_(&[address]);
            b.seal_all_blocks();
            b.finalize(config);
            self.define(id, context)?;
            id
        };
        let name = {
            let mut context = self.module.make_context();
            context
                .func
                .signature
                .params
                .extend((0..3).map(|_| AbiParam::new(pointer)));
            context.func.signature.returns.push(AbiParam::new(pointer));
            let id = self
                .module
                .declare_anonymous_function(&context.func.signature)?;
            context.func.name = UserFuncName::user(0, id.as_u32());
            let globals: Vec<_> = names
                .iter()
                .map(|&(class, full, short, canonical)| {
                    (
                        class,
                        self.module.declare_data_in_func(full, &mut context.func),
                        self.module.declare_data_in_func(short, &mut context.func),
                        canonical.map(|data| self.module.declare_data_in_func(data, &mut context.func)),
                    )
                })
                .collect();
            let config = self.module.target_config();
            let mut frontend = FunctionBuilderContext::new();
            let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
            let entry = b.create_block();
            b.append_block_params_for_function_params(entry);
            b.switch_to_block(entry);
            let params = b.block_params(entry).to_vec();
            let (class_object, mode, status) = (params[0], params[1], params[2]);
            let is_short = b.ins().icmp_imm_s(IntCC::Equal, mode, 1);
            let is_canonical = b.ins().icmp_imm_s(IntCC::Equal, mode, 2);
            let class = b
                .ins()
                .load(types::I64, MemFlagsData::new(), class_object, 8);
            let mut switch = cranelift_frontend::Switch::new();
            let fallback = b.create_block();
            let blocks: Vec<_> = globals
                .iter()
                .map(|&(class, full, short, canonical)| {
                    let block = b.create_block();
                    switch.set_entry(class as u128, block);
                    (block, full, short, canonical)
                })
                .collect();
            switch.emit(&mut b, class, fallback);
            for (block, full, short, canonical) in blocks {
                b.switch_to_block(block);
                let full = b.ins().symbol_value(types::I64, full);
                let short = b.ins().symbol_value(types::I64, short);
                let canonical = match canonical {
                    Some(data) => b.ins().symbol_value(types::I64, data),
                    None => b.ins().iconst(types::I64, 0),
                };
                let chosen = b.ins().select(is_short, short, full);
                let chosen = b.ins().select(is_canonical, canonical, chosen);
                b.ins().return_(&[chosen]);
            }
            b.switch_to_block(fallback);
            let code = b.ins().iconst(types::I32, super::unsupported_code());
            self.mark_unsupported(&mut b, -200013)?;
            b.ins().store(MemFlagsData::new(), code, status, 0);
            let zero = b.ins().iconst(types::I64, 0);
            b.ins().return_(&[zero]);
            b.seal_all_blocks();
            b.finalize(config);
            self.define(id, context)?;
            id
        };
        Ok(ClassHelpers {
            table,
            get_class,
            name,
            flags,
            supers,
        })
    }

    pub(super) fn class_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: ClassCall,
        stack: &mut Vec<Value>,
        status: Value,
        result: Kind,
    ) -> Result<()> {
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        match call {
            ClassCall::AssertionStatus | ClassCall::IsArray => {
                super::propagate(b, status, result);
                stack.push(b.ins().iconst(types::I32, 0));
                return Ok(());
            }
            ClassCall::ComponentType => {
                super::propagate(b, status, result);
                stack.push(b.ins().iconst(types::I64, 0));
                return Ok(());
            }
            _ => {}
        }
        let helpers = self.class_helpers.as_ref().ok_or("clases")?;
        if call == ClassCall::Superclass {
            let (supers, table) = (helpers.supers, helpers.table);
            let class = b.ins().load(types::I64, MemFlagsData::new(), this, 8);
            let supers = self.module.declare_data_in_func(supers, b.func);
            let table = self.module.declare_data_in_func(table, b.func);
            let supers = b.ins().symbol_value(types::I64, supers);
            let offset = b.ins().imul_imm_s(class, 8);
            let slot = b.ins().iadd(supers, offset);
            let id = b.ins().load(types::I64, MemFlagsData::new(), slot, 0);
            let table = b.ins().symbol_value(types::I64, table);
            let offset = b.ins().imul_imm_s(id, i64::from(CLASS_BYTES));
            let address = b.ins().iadd(table, offset);
            let null = b.ins().iconst(types::I64, 0);
            super::propagate(b, status, result);
            stack.push(b.ins().select(id, address, null));
            return Ok(());
        }
        let flag_mask = match call {
            ClassCall::IsPrimitive => Some(FLAG_PRIMITIVE),
            ClassCall::IsAnonymous => Some(FLAG_ANONYMOUS),
            ClassCall::IsLocal => Some(FLAG_LOCAL),
            ClassCall::IsInterface => Some(FLAG_INTERFACE),
            ClassCall::IsEnum => Some(FLAG_ENUM),
            ClassCall::IsSynthetic => Some(FLAG_SYNTHETIC),
            _ => None,
        };
        if let Some(mask) = flag_mask {
            let class_id = b.ins().load(types::I64, MemFlagsData::new(), this, 8);
            let flags_gv = self.module.declare_data_in_func(helpers.flags, b.func);
            let base = b.ins().symbol_value(types::I64, flags_gv);
            let addr = b.ins().iadd(base, class_id);
            let byte = b.ins().uload8(types::I32, MemFlagsData::new(), addr, 0);
            let masked = b.ins().band_imm_u(byte, i64::from(mask));
            let is_set = b.ins().icmp_imm_s(IntCC::NotEqual, masked, 0);
            super::propagate(b, status, result);
            stack.push(b.ins().uextend(types::I32, is_set));
            return Ok(());
        }
        let (get_class, name) = (helpers.get_class, helpers.name);
        let found = if call == ClassCall::Of {
            let get_class = self.module.declare_func_in_func(get_class, b.func);
            b.ins().call(get_class, &[this, status])
        } else {
            let name = self.module.declare_func_in_func(name, b.func);
            let mode_val = match call {
                ClassCall::SimpleName => 1,
                ClassCall::CanonicalName => 2,
                _ => 0,
            };
            let mode = b.ins().iconst(types::I64, mode_val);
            b.ins().call(name, &[this, mode, status])
        };
        let value = b.inst_results(found)[0];
        super::propagate(b, status, result);
        stack.push(value);
        Ok(())
    }

    /// `ldc Foo.class`.
    pub(super) fn class_literal(&mut self, b: &mut FunctionBuilder<'_>, id: i64) -> Result<Value> {
        let table = self.class_helpers.as_ref().ok_or("clases")?.table;
        let table = self.module.declare_data_in_func(table, b.func);
        let base = b.ins().symbol_value(types::I64, table);
        Ok(b.ins().iadd_imm_s(base, id * i64::from(CLASS_BYTES)))
    }
}

impl Emitter<'_> {
    /// `fn(receiver, arguments…, status, arena)` with the method's own types, calling `key` on
    /// a receiver of any class of the JAR (or lambda) that implements its interface; the
    /// modelled JDK classes and missing bodies report `UNSUPPORTED`. One per method, cached.
    pub(super) fn typed_interface_helper(
        &mut self,
        plain: &Plain,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
        key: &Key,
        parameters: &[Kind],
        result: Kind,
    ) -> Result<FuncId> {
        if let Some(&id) = self.typed_helpers.get(key) {
            return Ok(id);
        }
        let pointer = types::I64;
        let mut context = self.module.make_context();
        context.func.signature.params.push(AbiParam::new(pointer));
        context
            .func
            .signature
            .params
            .extend(parameters.iter().map(|kind| AbiParam::new(kind.ty())));
        context
            .func
            .signature
            .params
            .extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
        if result != Kind::Void {
            context
                .func
                .signature
                .returns
                .push(AbiParam::new(result.ty()));
        }
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)?;
        self.typed_helpers.insert(key.clone(), id);
        context.func.name = UserFuncName::user(0, id.as_u32());
        let (interface, name, descriptor) = key;
        // A server object answers on the server when the interface's method has a slot there,
        // as a NeoForge `DeferredHolder` a mod keeps as its `Supplier`.
        let foreign_slot = plain
            .host_slots
            .get(&(interface.clone(), name.clone(), descriptor.clone()))
            .copied()
            .and_then(|slot| {
                let types = plain.object_wire_types();
                Some((slot, super::host::wires(descriptor, types)?.0))
            });
        let mut targets = Vec::new();
        for class in &plain.concrete {
            if super::collections::modelled(class) || !plain.is_a(class, interface) {
                continue;
            }
            if foreign_slot.is_some() && class == super::host::FOREIGN {
                continue;
            }
            let reference = plain
                .resolve(class, name, descriptor)
                .and_then(|target| ids.get(&target))
                .map(|(function, ..)| {
                    self.module
                        .declare_func_in_func(*function, &mut context.func)
                });
            if let Some(reference) = reference {
                targets.push((plain.ids[class], reference));
            }
        }
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let status = params[params.len() - 2];
        let class = b.ins().load(types::I64, MemFlagsData::new(), params[0], 0);
        let mut switch = cranelift_frontend::Switch::new();
        let fallback = b.create_block();
        let cases: Vec<_> = targets
            .iter()
            .map(|&(class_id, target)| {
                let block = b.create_block();
                switch.set_entry(class_id as u128, block);
                (block, target)
            })
            .collect();
        // With `PUMPKIN_AOT_TRACE`, a receiver no case takes names this helper and its class:
        // -(1e9 + helper * 1e5 + class id), with `HELPER <n>` and `CLASS <id>` in the trace.
        self.typed_helper_count += 1;
        let helper_number = self.typed_helper_count;
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
            if helper_number == 1 {
                for (class, id) in &plain.ids {
                    eprintln!("CLASS {id} {class}");
                }
            }
            eprintln!("HELPER {helper_number} {}.{}{}", key.0, key.1, key.2);
        }
        let foreign = foreign_slot.map(|(slot, wires)| {
            let block = b.create_block();
            switch.set_entry(plain.ids[super::host::FOREIGN] as u128, block);
            (slot, wires, block)
        });
        let site = self.barrier_site(&mut b, 0)?;
        switch.emit(&mut b, class, fallback);
        for (block, target) in cases {
            b.switch_to_block(block);
            let found = b.ins().call(target, &params);
            let values = b.inst_results(found).to_vec();
            b.ins().return_(&values);
        }
        if let Some((slot, wires, block)) = foreign {
            b.switch_to_block(block);
            let arena = params[params.len() - 1];
            let arguments = &params[1..params.len() - 2];
            let answer = self.host_word(&mut b, slot, params[0], &wires, arguments, status, arena)?;
            if result == Kind::Void {
                b.ins().return_(&[]);
            } else {
                // The word as the result's type, as `host_call` reads it.
                let value = match result.ty() {
                    types::I32 => b.ins().ireduce(types::I32, answer),
                    types::F32 => {
                        let bits = b.ins().ireduce(types::I32, answer);
                        b.ins().bitcast(types::F32, MemFlagsData::new(), bits)
                    }
                    types::F64 => b.ins().bitcast(types::F64, MemFlagsData::new(), answer),
                    _ => answer,
                };
                b.ins().return_(&[value]);
            }
        }
        b.switch_to_block(fallback);
        let code = b.ins().iconst(types::I32, super::unsupported_code());
        if let Some((address, _)) = site {
            let code = b.ins().iadd_imm_s(class, 1_000_000_000 + helper_number * 100_000);
            let code = b.ins().ineg(code);
            b.ins().store(MemFlagsData::new(), code, address, 0);
        }
        b.ins().store(MemFlagsData::new(), code, status, 0);
        if result == Kind::Void {
            b.ins().return_(&[]);
        } else {
            let zero = super::zero(&mut b, result);
            b.ins().return_(&[zero]);
        }
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }
}

/// `Object.hashCode` of an object without its own: from its address.
pub(super) fn identity_hash(b: &mut FunctionBuilder<'_>, this: Value) -> Value {
    let shifted = b.ins().ushr_imm_u(this, 3);
    let mixed = b.ins().imul_imm_s(shifted, 0x9E37_79B1);
    let high = b.ins().ushr_imm_u(mixed, 33);
    b.ins().ireduce(types::I32, high)
}
