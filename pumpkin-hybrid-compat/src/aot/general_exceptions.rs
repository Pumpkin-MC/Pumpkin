//! Java exceptions in the general frontend. A thrown object waits in the arena's third word
//! with the status `THROWN`; the exceptions the JVM raises itself keep their own status and
//! become objects only when a handler catches them. Every throw in a method with handlers jumps
//! to one unwind block, which picks the first entry of the exception table that covers the
//! instruction and matches the class, as the JVM does.

use super::{Block, Emitter, Kind, MemberRef, Plain, Value, return_zero};
use crate::Result;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::{FunctionBuilder, Variable};
use std::cell::Cell;

/// A thrown object, in the arena at `EXCEPTION_SLOT`.
pub(super) const THROWN: i64 = 10;
/// A use of what the frontend does not reproduce, such as a JVM exception's message.
pub(super) const UNSUPPORTED: i64 = 11;
/// The arena: `[next, end, pending exception]`.
pub(super) const ARENA_HEADER: i32 = 32;
const EXCEPTION_SLOT: i32 = 16;
/// `detailMessage` and `cause`, after the class id.
pub(super) const MESSAGE: i32 = 8;
const CAUSE: i32 = 16;
pub(super) const THROWABLE_BYTES: i32 = 24;
const ILLEGAL_ARGUMENT: i64 = 9;
/// The message of an exception the JVM raised: its text is not reproduced.
pub(super) const JVM_MESSAGE: i64 = 1;

/// The JDK exceptions the frontend creates and catches, with their superclasses.
pub(super) const THROWABLES: &[(&str, Option<&str>)] = &[
    ("java/lang/Throwable", None),
    ("java/lang/Error", Some("java/lang/Throwable")),
    ("java/lang/LinkageError", Some("java/lang/Error")),
    (
        "java/lang/IncompatibleClassChangeError",
        Some("java/lang/LinkageError"),
    ),
    // What javac's `$SwitchMap$` tables catch for a constant a newer enum removed.
    (
        "java/lang/NoSuchFieldError",
        Some("java/lang/IncompatibleClassChangeError"),
    ),
    ("java/lang/Exception", Some("java/lang/Throwable")),
    ("java/util/concurrent/ExecutionException", Some("java/lang/Exception")),
    ("java/lang/RuntimeException", Some("java/lang/Exception")),
    // `Class.forName`'s, which the library's `Classes.forName` throws.
    ("java/lang/ReflectiveOperationException", Some("java/lang/Exception")),
    (
        "java/lang/ClassNotFoundException",
        Some("java/lang/ReflectiveOperationException"),
    ),
    // `Class.getConstructor`'s, which `class_casts` throws as it runs the constructor.
    (
        "java/lang/NoSuchMethodException",
        Some("java/lang/ReflectiveOperationException"),
    ),
    // A missing directory a mod lists: `FileSystemException(file)`'s message is the file, as
    // `Throwable(String)`'s.
    ("java/io/IOException", Some("java/lang/Exception")),
    ("java/nio/file/FileSystemException", Some("java/io/IOException")),
    (
        "java/nio/file/NoSuchFileException",
        Some("java/nio/file/FileSystemException"),
    ),
    (
        "java/lang/IllegalArgumentException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/NumberFormatException",
        Some("java/lang/IllegalArgumentException"),
    ),
    (
        "java/lang/IllegalStateException",
        Some("java/lang/RuntimeException"),
    ),
    // An exhaustive `switch` that meets a value no case covers.
    (
        "java/lang/MatchException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/ArithmeticException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/NullPointerException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/IndexOutOfBoundsException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/ArrayIndexOutOfBoundsException",
        Some("java/lang/IndexOutOfBoundsException"),
    ),
    (
        "java/lang/StringIndexOutOfBoundsException",
        Some("java/lang/IndexOutOfBoundsException"),
    ),
    (
        "java/lang/NegativeArraySizeException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/ClassCastException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/lang/UnsupportedOperationException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/util/NoSuchElementException",
        Some("java/lang/RuntimeException"),
    ),
    (
        "java/util/ConcurrentModificationException",
        Some("java/lang/RuntimeException"),
    ),
];

pub(super) fn is_throwable(name: &str) -> bool {
    THROWABLES.iter().any(|(class, _)| *class == name)
}

/// The class of each status the JVM raises.
pub(super) const RAISED: &[(i64, &str)] = &[
    (1, "java/lang/ArithmeticException"),
    (2, "java/lang/NullPointerException"),
    (4, "java/lang/NegativeArraySizeException"),
    (5, "java/lang/ArrayIndexOutOfBoundsException"),
    (7, "java/lang/ClassCastException"),
    (8, "java/lang/StringIndexOutOfBoundsException"),
    (9, "java/lang/IllegalArgumentException"),
    (12, "java/lang/IndexOutOfBoundsException"),
    (13, "java/util/NoSuchElementException"),
    (14, "java/util/ConcurrentModificationException"),
    (15, "java/lang/UnsupportedOperationException"),
    (16, "java/lang/IllegalStateException"),
    (17, "java/lang/NumberFormatException"),
];

thread_local! {
    /// The unwind block of the method being lowered, when it has handlers.
    static UNWIND: Cell<Option<Block>> = const { Cell::new(None) };
}

/// Leaves after a throw: to the method's unwind block, or back to the caller.
pub(super) fn unwind(builder: &mut FunctionBuilder<'_>, result: Kind) {
    match UNWIND.with(Cell::get) {
        Some(block) => {
            builder.ins().jump(block, &[]);
        }
        None => return_zero(builder, result),
    }
}

/// Routes the throws of one method's lowering to `block` until dropped.
pub(super) struct Unwinding;

impl Unwinding {
    pub(super) fn to(block: Option<Block>) -> Self {
        UNWIND.with(|unwind| unwind.set(block));
        Self
    }
}

impl Drop for Unwinding {
    fn drop(&mut self) {
        UNWIND.with(|unwind| unwind.set(None));
    }
}

/// An exception-table entry in instruction indices; `catch` `None` catches everything.
#[derive(Clone)]
pub(super) struct Handler {
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) target: usize,
    pub(super) catch: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ThrowableCall {
    Init,
    InitMessage,
    InitMessageCause,
    InitCause,
    GetMessage,
    GetCause,
    /// shortcut: checks its argument as the JDK does but keeps nothing, since no compiled
    /// method reads `getSuppressed`; store the list when one does.
    AddSuppressed,
    /// shortcut: prints nothing, as the server's log does not get the JVM's standard error;
    /// print the trace when a proof compares the log.
    PrintStackTrace,
}

impl ThrowableCall {
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        match self {
            Self::Init | Self::PrintStackTrace => (&[], Kind::Void),
            Self::InitMessage | Self::InitCause => (&[Kind::Ref], Kind::Void),
            Self::InitMessageCause => (&[Kind::Ref, Kind::Ref], Kind::Void),
            Self::GetMessage | Self::GetCause => (&[], Kind::Ref),
            Self::AddSuppressed => (&[Kind::Ref], Kind::Void),
        }
    }
}

/// The JDK constructors through `invokespecial`, and `getMessage` where no class of the JAR
/// overrides it.
pub(super) fn throwable_call(
    member: &MemberRef<'_>,
    special: bool,
    plain: &Plain,
) -> Option<ThrowableCall> {
    let class = member.class_name.as_ref();
    let name = member.name_and_type.name.as_ref();
    let descriptor = member.name_and_type.descriptor.as_ref();
    if special {
        if !is_throwable(class) || name != "<init>" {
            return None;
        }
        return Some(match descriptor {
            "()V" => ThrowableCall::Init,
            "(Ljava/lang/String;)V" => ThrowableCall::InitMessage,
            "(Ljava/lang/String;Ljava/lang/Throwable;)V" => ThrowableCall::InitMessageCause,
            "(Ljava/lang/Throwable;)V" => ThrowableCall::InitCause,
            _ => return None,
        });
    }
    let call = match (name, descriptor) {
        ("getMessage", "()Ljava/lang/String;") => ThrowableCall::GetMessage,
        ("getCause", "()Ljava/lang/Throwable;") => ThrowableCall::GetCause,
        ("addSuppressed", "(Ljava/lang/Throwable;)V") => ThrowableCall::AddSuppressed,
        ("printStackTrace", "()V") => ThrowableCall::PrintStackTrace,
        _ => return None,
    };
    let overridden = plain
        .methods
        .iter()
        .any(|(owner, method, signature)| {
            method == name && signature == descriptor && plain.is_a(owner, class)
        });
    (plain.is_a(class, "java/lang/Throwable") && !overridden).then_some(call)
}

impl Emitter<'_> {
    pub(super) fn throwable_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: ThrowableCall,
        stack: &mut Vec<Value>,
        status: Value,
        result: Kind,
    ) -> Result<()> {
        let count = call.signature().0.len();
        let arguments = stack.split_off(stack.len() - count);
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        let flags = MemFlagsData::new;
        match call {
            ThrowableCall::Init | ThrowableCall::PrintStackTrace => {}
            ThrowableCall::InitMessage => {
                b.ins().store(flags(), arguments[0], this, MESSAGE);
            }
            ThrowableCall::InitMessageCause => {
                b.ins().store(flags(), arguments[0], this, MESSAGE);
                b.ins().store(flags(), arguments[1], this, CAUSE);
            }
            // `Throwable(cause)` sets the message to the cause's `toString()`, which the
            // frontend does not build; a later `getMessage` reports it as unsupported.
            ThrowableCall::InitCause => {
                let marker = b.ins().iconst(types::I64, JVM_MESSAGE);
                let present = b.ins().select(arguments[0], marker, arguments[0]);
                b.ins().store(flags(), present, this, MESSAGE);
                b.ins().store(flags(), arguments[0], this, CAUSE);
            }
            // `cause == this ? null : cause`: an unset cause is 0 here.
            ThrowableCall::GetCause => {
                stack.push(b.ins().load(types::I64, flags(), this, CAUSE));
            }
            // "Self-suppression not permitted", then `requireNonNull`.
            ThrowableCall::AddSuppressed => {
                let other = arguments[0];
                let same = b.ins().icmp(IntCC::Equal, other, this);
                super::collections::fail_if(b, same, status, result, ILLEGAL_ARGUMENT);
                super::null_check(b, status, result, other);
            }
            ThrowableCall::GetMessage => {
                let message = b.ins().load(types::I64, flags(), this, MESSAGE);
                let unknown = b.ins().icmp_imm_s(IntCC::Equal, message, JVM_MESSAGE);
                let fail = b.create_block();
                let next = b.create_block();
                b.ins().brif(unknown, fail, &[], next, &[]);
                b.switch_to_block(fail);
                super::throw(b, status, result, UNSUPPORTED);
                b.switch_to_block(next);
                stack.push(message);
            }
        }
        Ok(())
    }
}

/// `athrow`: the object waits in the arena; a null one is a `NullPointerException`.
pub(super) fn athrow(
    b: &mut FunctionBuilder<'_>,
    object: Value,
    status: Value,
    arena: Value,
    result: Kind,
) {
    super::null_check(b, status, result, object);
    b.ins()
        .store(MemFlagsData::new(), object, arena, EXCEPTION_SLOT);
    super::throw(b, status, result, THROWN);
}

/// The class id a status stands for: the thrown object's, a JVM exception's, or 0 for the
/// statuses Java never throws (a full arena or a failed initializer).
fn exception_id(
    b: &mut FunctionBuilder<'_>,
    plain: &Plain,
    code: Value,
    arena: Value,
) -> (Value, Value) {
    let thrown = b.ins().icmp_imm_s(IntCC::Equal, code, THROWN);
    let read = b.create_block();
    let raised = b.create_block();
    let joined = b.create_block();
    let id = b.append_block_param(joined, types::I64);
    let object = b
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, EXCEPTION_SLOT);
    b.ins().brif(thrown, read, &[], raised, &[]);
    b.switch_to_block(read);
    let own = b.ins().load(types::I64, MemFlagsData::new(), object, 0);
    b.ins().jump(joined, &[own.into()]);
    b.switch_to_block(raised);
    let mut value = b.ins().iconst(types::I64, 0);
    for &(status, class) in RAISED {
        let matches = b.ins().icmp_imm_s(IntCC::Equal, code, status);
        let class = b.ins().iconst(types::I64, plain.ids[class]);
        value = b.ins().select(matches, class, value);
    }
    b.ins().jump(joined, &[value.into()]);
    b.switch_to_block(joined);
    (id, thrown)
}

/// The unwind block: the first entry covering the instruction whose class matches catches
/// the exception, which it receives as an object; otherwise the method returns with it.
#[expect(clippy::too_many_arguments)]
pub(super) fn lower_unwind(
    b: &mut FunctionBuilder<'_>,
    unwind_block: Block,
    handlers: &[Handler],
    blocks: &std::collections::BTreeMap<usize, Block>,
    plain: &Plain,
    at: Variable,
    status: Value,
    arena: Value,
    result: Kind,
) {
    b.switch_to_block(unwind_block);
    let code = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
    let code = b.ins().sextend(types::I64, code);
    let index = b.use_var(at);
    let (id, thrown) = exception_id(b, plain, code, arena);
    for handler in handlers {
        let covered_from =
            b.ins()
                .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, index, handler.start as i64);
        let covered_to = b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, index, handler.end as i64);
        let covered = b.ins().band(covered_from, covered_to);
        let caught = match &handler.catch {
            None => b.ins().icmp_imm_s(IntCC::NotEqual, id, 0),
            Some(class) => {
                let mut caught = b.ins().iconst(types::I8, 0);
                for member in plain.family(class) {
                    let same = b.ins().icmp_imm_s(IntCC::Equal, id, member);
                    caught = b.ins().bor(caught, same);
                }
                caught
            }
        };
        let taken = b.ins().band(covered, caught);
        let catch = b.create_block();
        let next = b.create_block();
        b.ins().brif(taken, catch, &[], next, &[]);
        b.switch_to_block(catch);
        // A JVM exception becomes an object of its class, with a message it cannot read.
        let own = b.create_block();
        let made = b.create_block();
        let handled = b.create_block();
        let object = b.append_block_param(handled, types::I64);
        b.ins().brif(thrown, own, &[], made, &[]);
        b.switch_to_block(own);
        let pending = b
            .ins()
            .load(types::I64, MemFlagsData::new(), arena, EXCEPTION_SLOT);
        b.ins().jump(handled, &[pending.into()]);
        b.switch_to_block(made);
        let size = b.ins().iconst(types::I64, i64::from(THROWABLE_BYTES));
        let fresh = super::allocate(b, arena, status, result, size);
        b.ins().store(MemFlagsData::new(), id, fresh, 0);
        let marker = b.ins().iconst(types::I64, JVM_MESSAGE);
        b.ins().store(MemFlagsData::new(), marker, fresh, MESSAGE);
        b.ins().jump(handled, &[fresh.into()]);
        b.switch_to_block(handled);
        let clear = b.ins().iconst(types::I32, 0);
        b.ins().store(MemFlagsData::new(), clear, status, 0);
        b.ins().jump(blocks[&handler.target], &[object.into()]);
        b.switch_to_block(next);
    }
    return_zero(b, result);
}
