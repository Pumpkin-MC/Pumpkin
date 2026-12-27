//! Host interfaces: interfaces outside the JDK, such as Bukkit's, that no class of the JAR
//! implements. Their objects belong to the server, which keeps one wrapper `[FOREIGN id,
//! handle]` per object in its own memory, so `==` between them is Java's identity. A call on
//! one goes through the exported table `pumpkin_aot_host`, which the server fills before the
//! first call: slot `i` is `fn(slot, receiver, arguments…, status, arena) -> i64`, with each
//! reference passed as its pointer. Strings the server returns or passes are immutable objects
//! with the module's layout, built in the server's memory with the exported class ids.

use super::{Emitter, Key, Kind, MemberRef, Plain, Value};
use crate::Result;
use cafebabe::{ClassFile, bytecode::Opcode};
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use cranelift_frontend::FunctionBuilder;
use cranelift_module::{DataDescription, DataId, Linkage, Module};
use std::collections::{BTreeMap, BTreeSet};

/// The class of the server's wrappers.
pub(super) const FOREIGN: &str = "pumpkin/Foreign";
pub(super) const FOREIGN_BYTES: i32 = 24;
pub(super) const HOST_TABLE: &str = "pumpkin_aot_host";
pub(super) const STRING_ID: &str = "pumpkin_aot_string_id";
pub(super) const FOREIGN_ID: &str = "pumpkin_aot_foreign_id";
/// Where a wrapper has its object's `hashCode`, with a bit above it once the server left it.
pub(in crate::aot) const KEPT_HASH: i32 = 16;
/// Arguments a host method may take, besides its receiver.
pub(super) const MAX_ARGUMENTS: usize = 8;
/// A class whose objects belong to the server, in the fixtures: it and its subclasses are
/// host classes.
pub(super) const HOST_MARKER: &str = "pumpkin/Host";
/// Minecraft's world types, whose objects are Pumpkin's: a use of one goes through the table.
pub(super) const MINECRAFT_HOST: &[&str] = &[
    "net/minecraft/core/BlockPos",
    "net/minecraft/core/registries/Registries",
    "net/minecraft/network/protocol/Packet",
    "net/minecraft/network/protocol/game/ClientboundSetEntityMotionPacket",
    "net/minecraft/resources/Identifier",
    "net/minecraft/resources/ResourceKey",
    "net/minecraft/server/MinecraftServer",
    "net/minecraft/server/level/ServerChunkCache",
    "net/minecraft/server/level/ServerLevel",
    "net/minecraft/server/level/ServerPlayer",
    "net/minecraft/server/network/ServerGamePacketListenerImpl",
    "net/minecraft/world/InteractionResult",
    "net/minecraft/world/InteractionResult$Success",
    "net/minecraft/world/damagesource/DamageSource",
    "net/minecraft/world/damagesource/DamageSources",
    "net/minecraft/world/entity/Entity",
    "net/minecraft/world/entity/player/Player",
    "net/minecraft/world/level/BlockGetter",
    "net/minecraft/world/level/Level",
    "net/minecraft/world/level/Level$ExplosionInteraction",
    "net/minecraft/world/level/block/Block",
    "net/minecraft/world/level/block/Blocks",
    "net/minecraft/world/level/block/state/BlockState",
    "net/minecraft/world/phys/BlockHitResult",
    "net/minecraft/world/phys/Vec3",
];

/// The JDK's file types, the loggers Minecraft ships and Brigadier's futures, the server's in
/// a mod compiled against Minecraft's types: the server reads and writes the files, keeps the
/// log and completes the suggestions.
const SERVER_FILES: [&str; 36] = [
    // The file primitives under the frontend's own `java.io` streams.
    "pumpkin/library/HostFiles",
    // What the library's models ask of the server's entities.
    "pumpkin/library/HostEntities",
    // The server's side of its own objects' codecs.
    "pumpkin/library/HostCodecs",
    // The server's clock (`System.currentTimeMillis` and `nanoTime`).
    "pumpkin/library/HostClock",
    // What a creature asks of its level, which the companion of `Level` puts in vanilla's terms.
    "pumpkin/library/HostLevel",
    // The lookup a Forge mod hands its bus group with a class to register: the server's, which
    // finds the class's listeners itself.
    "java/lang/invoke/MethodHandles",
    "java/lang/invoke/MethodHandles$Lookup",
    "java/nio/file/Path",
    "java/nio/file/Paths",
    "java/io/File",
    "java/io/FileReader",
    "java/io/FileWriter",
    "java/io/Reader",
    "java/io/Writer",
    "java/nio/file/Files",
    "java/nio/file/CopyOption",
    "java/nio/file/StandardCopyOption",
    "java/nio/file/LinkOption",
    "java/nio/file/OpenOption",
    "java/io/BufferedReader",
    "java/io/BufferedWriter",
    "java/io/PrintWriter",
    "java/util/Scanner",
    "java/nio/file/StandardOpenOption",
    "java/nio/file/attribute/FileAttribute",
    // The charsets a file is read or written in.
    "java/nio/charset/Charset",
    "java/nio/charset/StandardCharsets",
    // `System.out`'s stream; `System` itself stays the frontend's.
    "java/io/PrintStream",
    "org/apache/logging/log4j/LogManager",
    "org/apache/logging/log4j/Logger",
    "org/slf4j/LoggerFactory",
    "org/slf4j/Logger",
    // A Bukkit plugin's logger, its levels, and JUL handlers (e.g. GraalLogger).
    "java/util/logging/Logger",
    "java/util/logging/Level",
    "java/util/logging/Handler",
    // What a command's suggestion provider returns to Brigadier.
    "java/util/concurrent/CompletableFuture",
];

/// The packages of the Bukkit platform: the server's in a plugin.
pub const BUKKIT_PLATFORM: [&str; 7] = [
    "org/bukkit/",
    "org/spigotmc/",
    "io/papermc/paper/",
    "com/destroystokyo/paper/",
    "net/kyori/",
    "net/md_5/bungee/",
    "co/aikar/",
];

/// GraalVM's polyglot API, the server's even when a mod nests GraalVM (Cobblemon runs Pokémon
/// Showdown's JavaScript on it): the server runs the scripts.
pub const SERVER_SCRIPTING: &str = "org/graalvm/polyglot/";

/// Whether the JAR compiles against Minecraft's types as the server's: some name of
/// `MINECRAFT_HOST` is a host class, which it is not when compiling Minecraft itself.
pub(super) fn against_minecraft(host: &BTreeSet<String>) -> bool {
    MINECRAFT_HOST.iter().any(|name| host.contains(*name))
}

/// The JDK calls on what a server method returns as an `Iterable` or `Iterator`: when the
/// object is a server wrapper they go to the server, other objects keep their model.
pub(super) const HOST_ITERATION: [(&str, &str, &str); 3] = [
    ("java/lang/Iterable", "iterator", "()Ljava/util/Iterator;"),
    ("java/util/Iterator", "hasNext", "()Z"),
    ("java/util/Iterator", "next", "()Ljava/lang/Object;"),
];

/// What crosses to the server: integers of up to 64 bits, decimals as their bits, strings and
/// server objects.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Wire {
    Int,
    Long,
    Float,
    Double,
    Str,
    Foreign,
    Void,
}

impl Wire {
    pub(super) const fn kind(self) -> Kind {
        match self {
            Self::Int => Kind::Int,
            Self::Long => Kind::Long,
            Self::Float => Kind::Float,
            Self::Double => Kind::Double,
            Self::Str | Self::Foreign => Kind::Ref,
            Self::Void => Kind::Void,
        }
    }
}

/// How a host slot is called.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum HostOp {
    /// A method or field access on a server object, which is the receiver.
    Call,
    /// A static method or field, or a constructor, which return the object they make.
    Static,
    /// `instanceof`, and `checkcast` throwing when it fails: the receiver is the object.
    Instanceof,
    Checkcast,
}

/// The table key and use of a host-class opcode: methods keep their name, `super.` marks a
/// non-virtual call, and fields read as `get.`, `set.` and `static.`.
pub(super) fn host_key(opcode: &Opcode<'_>, plain: &Plain) -> Option<(Key, HostOp)> {
    // Server interfaces only take calls; host classes also fields, statics, constructors and
    // type tests.
    let foreign = &plain.host_classes;
    // A hosted class's own methods compile; what it inherits from its host class is the server's.
    let host = |class: &str| foreign.contains(class) || plain.hosted.contains(class);
    let inherited = |call: &MemberRef<'_>| {
        foreign.contains(call.class_name.as_ref())
            || (plain.hosted.contains(call.class_name.as_ref())
                && plain.hosted_target(call).is_none())
            || !plain.hosted.contains(call.class_name.as_ref())
                && plain
                    .resolve(
                        &call.class_name,
                        &call.name_and_type.name,
                        &call.name_and_type.descriptor,
                    )
                    .is_none()
    };
    let member = |member: &MemberRef<'_>, name: String, descriptor: String| {
        (member.class_name.to_string(), name, descriptor)
    };
    let name = |member: &MemberRef<'_>| member.name_and_type.name.to_string();
    let descriptor = |member: &MemberRef<'_>| member.name_and_type.descriptor.to_string();
    Some(match opcode {
        Opcode::Invokeinterface(call, _) if plain.foreign.contains(call.class_name.as_ref()) => {
            (super::member_key(call), HostOp::Call)
        }
        Opcode::Invokeinterface(call, _) | Opcode::Invokevirtual(call)
            if host(&call.class_name) && inherited(call) =>
        {
            (super::member_key(call), HostOp::Call)
        }
        Opcode::Invokespecial(call) if call.name_and_type.name == "<init>" => {
            // A hosted class's constructor that only calls its superclass's is the server's,
            // which makes the object; inside a constructor, `super(...)` stays the JAR's call.
            if !foreign.contains(call.class_name.as_ref())
                && !plain.constructible.contains(call.class_name.as_ref())
            {
                return None;
            }
            let descriptor = descriptor(call);
            let (parameters, _) = descriptor.split_once(')')?;
            let made = format!("{parameters})L{};", call.class_name);
            (member(call, name(call), made), HostOp::Static)
        }
        Opcode::Invokespecial(call) if foreign.contains(call.class_name.as_ref()) => (
            member(call, format!("super.{}", name(call)), descriptor(call)),
            HostOp::Call,
        ),
        // `super.m()` naming a JAR class that inherits `m` from its host class.
        Opcode::Invokespecial(call)
            if plain.hosted.contains(call.class_name.as_ref()) && plain.hosted_special(call).is_none() =>
        {
            let parent = |class: &str| plain.hosted_supers.get(class);
            let owner = std::iter::successors(parent(&call.class_name), |class| parent(class))
                .find(|class| foreign.contains(class.as_str()))?;
            ((owner.clone(), format!("super.{}", name(call)), descriptor(call)), HostOp::Call)
        }
        Opcode::Invokestatic(call) if foreign.contains(call.class_name.as_ref()) => {
            (super::member_key(call), HostOp::Static)
        }
        // `new` of a hosted class whose constructor compiles: the server makes its object.
        Opcode::Invokestatic(call)
            if plain.hosted.contains(call.class_name.as_ref())
                && call.name_and_type.name == super::mixins::HOSTED_NEW =>
        {
            (super::member_key(call), HostOp::Static)
        }
        // A static method naming a JAR class that inherits it from its host class.
        Opcode::Invokestatic(call)
            if plain.hosted.contains(call.class_name.as_ref()) =>
        {
            let chain = std::iter::successors(Some(&*call.class_name), |class| plain.hosted_supers.get(*class).map(String::as_str));
            let owner = chain
                .take_while(|class| !plain.hosted_statics.contains(&(class.to_string(), name(call), descriptor(call))))
                .find(|class| foreign.contains(*class))?;
            ((owner.to_owned(), name(call), descriptor(call)), HostOp::Static)
        }
        // The empty set Minecraft's `teleportTo` takes for its relative movements: the
        // server's, so a host class can receive it.
        Opcode::Invokestatic(call)
            if !foreign.is_empty()
                && call.class_name == "java/util/Set"
                && call.name_and_type.name == "of"
                && call.name_and_type.descriptor == "()Ljava/util/Set;" =>
        {
            (super::member_key(call), HostOp::Static)
        }
        Opcode::Getfield(field) if host(&field.class_name) => (
            member(
                field,
                format!("get.{}", name(field)),
                format!("(){}", descriptor(field)),
            ),
            HostOp::Call,
        ),
        Opcode::Putfield(field) if host(&field.class_name) => (
            member(
                field,
                format!("set.{}", name(field)),
                format!("({})V", descriptor(field)),
            ),
            HostOp::Call,
        ),
        // `System.out`, the server's output, for a JAR compiled against its classes.
        Opcode::Getstatic(field)
            if foreign.contains("java/io/PrintStream")
                && field.class_name == "java/lang/System"
                && field.name_and_type.name == "out" =>
        {
            (
                member(
                    field,
                    format!("static.{}", name(field)),
                    format!("(){}", descriptor(field)),
                ),
                HostOp::Static,
            )
        }
        Opcode::Getstatic(field) if foreign.contains(field.class_name.as_ref()) => (
            member(
                field,
                format!("static.{}", name(field)),
                format!("(){}", descriptor(field)),
            ),
            HostOp::Static,
        ),
        Opcode::Instanceof(cafebabe::constant_pool::ObjectArrayType::BinaryName(class))
        | Opcode::Checkcast(cafebabe::constant_pool::ObjectArrayType::BinaryName(class))
            if foreign.contains(class.as_ref())
                || plain.mixin_interfaces.contains(class.as_ref())
                || plain.hosted.contains(class.as_ref())
                || server_implements(class, plain)
                // A JAR interface only hosted classes implement: the server's objects are its.
                || plain.hosted_implements.values().any(|all| all.contains(class.as_ref()))
                // A JDK interface server classes implement: the server's enums are
                // `Comparable` (a state value), its registries `Iterable`.
                || (!foreign.is_empty() && super::server_jdk_interfaces().contains(class.as_ref())) =>
        {
            let op = if matches!(opcode, Opcode::Instanceof(_)) {
                HostOp::Instanceof
            } else {
                HostOp::Checkcast
            };
            // A hosted class's objects are the server's, which knows which it made of it.
            let name = if foreign.contains(class.as_ref())
                || plain.mixin_interfaces.contains(class.as_ref())
                || server_implements(class, plain)
            {
                "instanceof"
            } else {
                "instanceof.hosted"
            };
            ((class.to_string(), name.to_owned(), "()Z".to_owned()), op)
        }
        // The class literal of a hosted class, which has no `Class` here: the server's, as
        // `SynchedEntityData.defineId(NPCEntity.class, …)` names the entity class.
        Opcode::Ldc(cafebabe::constant_pool::Loadable::ClassInfo(class))
        | Opcode::LdcW(cafebabe::constant_pool::Loadable::ClassInfo(class))
            if plain.hosted.contains(class.as_ref()) && !plain.ids.contains_key(class.as_ref()) =>
        {
            ((class.to_string(), "class".to_owned(), "()Ljava/lang/Class;".to_owned()), HostOp::Static)
        }
        _ => return None,
    })
}

/// Whether the server may pass its own objects as this class of Minecraft compiled with a mod.
pub(super) fn shared_name(name: &str) -> bool {
    // A player's own inventory screen is the engine's; the menus a mod opens are the module's.
    name == "net/minecraft/world/inventory/AbstractContainerMenu"
        || name.strip_prefix("net/minecraft/world/entity/")
            .is_some_and(|rest| !rest.starts_with("ai/") && !rest.contains('$'))
}

/// The slot that reads or writes a field of a `shared` class on a server object.
pub(super) fn shared_field(opcode: &Opcode<'_>, plain: &Plain) -> Option<(usize, Vec<Wire>, Wire)> {
    let key = shared_key(opcode, plain)?;
    let slot = *plain.host_slots.get(&key)?;
    let (arguments, returned) = wires(&key.2, plain.object_wire_types())?;
    Some((slot, arguments, returned))
}

/// The table key of a use of a `shared` class, for the server's objects.
fn shared_key(opcode: &Opcode<'_>, plain: &Plain) -> Option<Key> {
    match opcode {
        Opcode::Invokevirtual(call) if plain.shared.contains(call.class_name.as_ref()) => Some(super::member_key(call)),
        Opcode::Getfield(field) if plain.shared.contains(field.class_name.as_ref()) => {
            let (class, name, descriptor) = super::member_key(field);
            Some((class, format!("get.{name}"), format!("(){descriptor}")))
        }
        Opcode::Putfield(field) if plain.shared.contains(field.class_name.as_ref()) => {
            let (class, name, descriptor) = super::member_key(field);
            Some((class, format!("set.{name}"), format!("({descriptor})V")))
        }
        _ => None,
    }
}

/// A server's answer as the module's value of its kind.
pub(super) fn unwire(b: &mut FunctionBuilder<'_>, wire: Wire, word: Value) -> Option<Value> {
    match wire {
        Wire::Void => None,
        Wire::Int => Some(b.ins().ireduce(types::I32, word)),
        Wire::Float => {
            let bits = b.ins().ireduce(types::I32, word);
            Some(b.ins().bitcast(types::F32, MemFlagsData::new(), bits))
        }
        Wire::Double => Some(b.ins().bitcast(types::F64, MemFlagsData::new(), word)),
        Wire::Long | Wire::Str | Wire::Foreign => Some(word),
    }
}

/// A type compiled with a mod that the server's enums also are, as `DyeColor` is an `Enum` and a
/// `StringRepresentable`, or as Brigadier's argument types: the server says which of its objects
/// are one.
fn server_implements(class: &str, plain: &Plain) -> bool {
    (matches!(
        class,
        // A player's inventory, among the menus' containers, is the server's.
        "net/minecraft/util/StringRepresentable" | "com/mojang/brigadier/arguments/ArgumentType" | "net/minecraft/world/Container"
    ) && plain.mixed.contains(class))
        || plain.shared.contains(class)
        || (plain.jar_interfaces.contains(class) && shared_name(class) && against_minecraft(&plain.host_classes))
        || (matches!(class, "java/lang/Enum" | "java/lang/Throwable") && against_minecraft(&plain.host_classes))
}

/// The wire types of a method descriptor, when every type can cross.
pub(super) fn wires(descriptor: &str, foreign: &BTreeSet<String>) -> Option<(Vec<Wire>, Wire)> {
    let (parameters, result) = descriptor.strip_prefix('(')?.split_once(')')?;
    let one = |rest: &mut &str| -> Option<Wire> {
        let wire = match rest.as_bytes().first()? {
            b'Z' | b'B' | b'C' | b'S' | b'I' => Wire::Int,
            b'J' => Wire::Long,
            b'F' => Wire::Float,
            b'D' => Wire::Double,
            b'V' => Wire::Void,
            // An array of references is the server's, or one the module made that the server
            // only reads, as `Files.exists` gets its empty `LinkOption[]`.
            // An array of primitives the module made, which the server reads or the module
            // gets from it, as `LongArrayTag`'s `long[]`.
            b'[' if rest
                .as_bytes()
                .get(1)
                .is_some_and(|kind| b"ZBCSIJFD".contains(kind)) =>
            {
                *rest = &rest[2..];
                return foreign.contains("java/lang/Object").then_some(Wire::Foreign);
            }
            b'[' if rest.as_bytes().get(1) == Some(&b'L') => {
                let (name, after) = rest[2..].split_once(';')?;
                *rest = after;
                return (name == super::strings::STRING || foreign.contains(name))
                    .then_some(Wire::Foreign);
            }
            b'L' => {
                let (name, after) = rest[1..].split_once(';')?;
                *rest = after;
                // A `CharSequence` the server takes is read as a string.
                return if name == super::strings::STRING || name == "java/lang/CharSequence" {
                    Some(Wire::Str)
                } else if foreign.contains(name) {
                    Some(Wire::Foreign)
                } else {
                    None
                };
            }
            _ => return None,
        };
        *rest = &rest[1..];
        Some(wire)
    };
    let mut rest = parameters;
    let mut list = Vec::new();
    while !rest.is_empty() {
        let wire = one(&mut rest)?;
        if wire == Wire::Void {
            return None;
        }
        list.push(wire);
    }
    let mut rest = result;
    let returned = one(&mut rest)?;
    rest.is_empty().then_some((list, returned))
}

/// Entry points take primitives, strings and server objects, all of which the server owns.
pub(super) fn exportable(descriptor: &str, foreign: &BTreeSet<String>) -> bool {
    let Some(parameters) = descriptor
        .strip_prefix('(')
        .and_then(|rest| rest.split_once(')'))
        .map(|(parameters, _)| parameters)
    else {
        return false;
    };
    let mut rest = parameters;
    while let Some(first) = rest.chars().next() {
        if "ZBCSIJFD".contains(first) {
            rest = &rest[1..];
            continue;
        }
        // A `String[]`, which the server makes in the module's memory, as a command's arguments.
        if let Some(after) = rest.strip_prefix("[Ljava/lang/String;") {
            rest = after;
            continue;
        }
        let Some((name, after)) = rest.strip_prefix('L').and_then(|name| name.split_once(';'))
        else {
            return false;
        };
        if name != super::strings::STRING && !foreign.contains(name) {
            return false;
        }
        rest = after;
    }
    true
}

/// The interfaces called through `invokeinterface` that are outside the JDK and implemented by
/// no class the frontend knows, and a table slot for each of their methods.
pub(super) fn host_interfaces(
    parsed: &[ClassFile<'_>],
    plain: &mut Plain,
    host_classes: &BTreeSet<String>,
) {
    let mut members: Vec<MemberRef<'_>> = Vec::new();
    for class in parsed {
        for method in &class.methods {
            let Ok(body) = super::unique_code_body(method) else {
                continue;
            };
            let Some(code) = body.bytecode.as_ref() else {
                continue;
            };
            for (_, opcode) in &code.opcodes {
                if let Opcode::Invokeinterface(member, _) = opcode {
                    members.push(member.clone());
                }
            }
        }
    }
    // Each owner once: `family` walks every class.
    let owners: BTreeSet<String> = members
        .iter()
        .map(|member| member.class_name.to_string())
        .collect();
    let mut foreign: BTreeSet<String> = owners
        .into_iter()
        .filter(|owner| {
            !owner.starts_with("java/")
                && !owner.starts_with("javax/")
                && plain.family(owner).is_empty()
        })
        .collect();
    foreign.extend(host_classes.iter().cloned());
    // A server mixin's interfaces are its target's, as `IServerLevel` is `ServerLevel`'s.
    for class in parsed
        .iter()
        .filter(|class| plain.server_mixins.contains(&*class.this_class))
    {
        plain
            .mixin_interfaces
            .extend(class.interfaces.iter().map(ToString::to_string));
    }
    foreign.extend(plain.mixin_interfaces.iter().cloned());
    // The JARs' interfaces that module classes implement: the server may pass its own.
    let interfaces: BTreeSet<String> = parsed
        .iter()
        .filter(|class| class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .collect();
    plain.mixed = members
        .iter()
        .map(|member| member.class_name.to_string())
        .filter(|owner| interfaces.contains(owner) && !foreign.contains(owner))
        .collect();
    plain.foreign = foreign;
    plain.host_classes.clone_from(host_classes);
    // `Object`, `Iterable` and `Iterator` cross only to host classes, which check them.
    let types = plain.wire_types().clone();
    let interface_types: BTreeSet<String> =
        plain.foreign.iter().chain(&plain.hosted).cloned().collect();
    let mut slots = BTreeMap::new();
    for class in parsed {
        for method in &class.methods {
            let Ok(body) = super::unique_code_body(method) else {
                continue;
            };
            let Some(code) = body.bytecode.as_ref() else {
                continue;
            };
            for (_, opcode) in &code.opcodes {
                let Some((key, _)) = host_key(opcode, plain) else {
                    continue;
                };
                // Pumpkin's own host checks what crosses for a server mixin, as for host classes.
                // A hosted class's fields and the calls that make its object carry the
                // module's objects, as a block's `Supplier`, which the server keeps for it.
                let hosted_own = plain.hosted.contains(&key.0)
                    && (key.1.starts_with("get.")
                        || key.1.starts_with("set.")
                        || key.1.starts_with("pumpkin$")
                        || key.1 == "class");
                let types = if plain.host_classes.contains(&key.0)
                    || key.0 == "java/util/Set"
                    || !plain.server_mixins.is_empty()
                    || hosted_own
                {
                    &types
                } else {
                    &interface_types
                };
                let wired = wires(&key.2, types)
                    .is_some_and(|(arguments, _)| arguments.len() <= MAX_ARGUMENTS);
                if !slots.contains_key(&key) && wired {
                    let slot = slots.len();
                    slots.insert(key, slot);
                }
            }
        }
    }
    // A slot for each method called on a mixed interface, for a server object's call.
    let mixed_types = plain.wire_types().clone();
    for member in &members {
        let key = super::member_key(member);
        if !plain.mixed.contains(&key.0) || slots.contains_key(&key) {
            continue;
        }
        if wires(&key.2, &mixed_types).is_some_and(|(arguments, _)| arguments.len() <= MAX_ARGUMENTS) {
            let slot = slots.len();
            slots.insert(key, slot);
        }
    }
    // And for each use of a class whose objects are the module's or the server's.
    if !plain.shared.is_empty() {
        let types = plain.object_wire_types().clone();
        for class in parsed {
            for method in &class.methods {
                let Some(code) = super::unique_code_body(method).ok().and_then(|body| body.bytecode.as_ref()) else {
                    continue;
                };
                for (_, opcode) in &code.opcodes {
                    let Some(key) = shared_key(opcode, plain).filter(|key| !slots.contains_key(key)) else {
                        continue;
                    };
                    if wires(&key.2, &types).is_some_and(|(arguments, _)| arguments.len() <= MAX_ARGUMENTS) {
                        let slot = slots.len();
                        slots.insert(key, slot);
                    }
                }
            }
        }
    }
    // A server object's text, which `String.valueOf` and concatenation ask the server for, and
    // for a mod its `equals` and `hashCode`, which its maps and sets ask.
    if !plain.foreign.is_empty() {
        let reserved = vec![("toString", "()Ljava/lang/String;")];
        let mut reserved: Vec<(&str, &str, &str)> =
            reserved.into_iter().map(|(name, descriptor)| ("java/lang/Object", name, descriptor)).collect();
        if against_minecraft(&plain.host_classes) {
            reserved.extend([
                ("java/lang/Object", "equals", "(Ljava/lang/Object;)Z"),
                ("java/lang/Object", "hashCode", "()I"),
                // A Minecraft enum's order, which a `TreeMap` of it asks.
                ("java/lang/Comparable", "compareTo", "(Ljava/lang/Object;)I"),
                // And as an `Enum`, which a packet writes by its order.
                ("java/lang/Enum", "ordinal", "()I"),
                ("java/lang/Enum", "name", "()Ljava/lang/String;"),
                // A NeoForge `DeferredHolder` a mod keeps as its `Supplier`.
                ("java/util/function/Supplier", "get", "()Ljava/lang/Object;"),
            ]);
        }
        for (class, name, descriptor) in reserved {
            let key = (class.to_owned(), name.to_owned(), descriptor.to_owned());
            if !slots.contains_key(&key) {
                let slot = slots.len();
                slots.insert(key, slot);
            }
        }
    }
    // Against Minecraft, a server object may be a JDK list, as an NBT `ListTag`: its calls
    // through `List` and `Collection` go to the server, which answers them or refuses. Also
    // `Set`, as a Bukkit section's `getKeys`, and `Map`, as `DispenserBlock.DISPENSER_REGISTRY`.
    if against_minecraft(&plain.host_classes) {
        let types = plain.wire_types().clone();
        for member in &members {
            let key = super::member_key(member);
            if !matches!(key.0.as_str(), "java/util/List" | "java/util/Collection" | "java/util/Set" | "java/util/Map")
                || slots.contains_key(&key)
            {
                continue;
            }
            if wires(&key.2, &types).is_some_and(|(arguments, _)| arguments.len() <= MAX_ARGUMENTS) {
                let slot = slots.len();
                slots.insert(key, slot);
            }
        }
    }
    // The server's iterables iterate on the server; against Minecraft, also its lists.
    let iterates = against_minecraft(&plain.host_classes)
        || slots.keys().any(|(_, _, descriptor)| {
            descriptor.ends_with(")Ljava/lang/Iterable;")
                || descriptor.ends_with(")Ljava/util/Iterator;")
        });
    if iterates {
        for (class, name, descriptor) in HOST_ITERATION {
            let key = (class.to_owned(), name.to_owned(), descriptor.to_owned());
            let slot = slots.len();
            slots.entry(key).or_insert(slot);
        }
    }
    plain.host_slots = slots;
}

/// Exported data the server reads: the class ids it writes into its wrappers and strings,
/// and the table of its functions.
pub(super) struct HostData {
    pub(super) table: DataId,
}

impl Emitter<'_> {
    pub(super) fn host_data(
        &mut self,
        slots: usize,
        string_id: i64,
        foreign_id: i64,
    ) -> Result<HostData> {
        for (name, value) in [(STRING_ID, string_id), (FOREIGN_ID, foreign_id)] {
            let data = self
                .module
                .declare_data(name, Linkage::Export, false, false)?;
            let mut description = DataDescription::new();
            description.define(value.to_le_bytes().to_vec().into_boxed_slice());
            self.module.define_data(data, &description)?;
        }
        let table = self
            .module
            .declare_data(HOST_TABLE, Linkage::Export, true, false)?;
        let mut description = DataDescription::new();
        description.define_zeroinit(8 * slots.max(1));
        self.module.define_data(table, &description)?;
        Ok(HostData { table })
    }

    /// A call to the server: the receiver, if any, and the arguments as raw words, decimals as
    /// their bits, then the status check, since the server may throw.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn host_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        slot: usize,
        arguments: &[Wire],
        returned: Wire,
        has_receiver: bool,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let values = stack.split_off(stack.len() - arguments.len());
        let receiver = if has_receiver {
            let receiver = stack.pop().ok_or("pila vacía")?;
            super::null_check(b, status, result, receiver);
            receiver
        } else {
            b.ins().iconst(types::I64, 0)
        };
        let word = self.host_word(b, slot, receiver, arguments, &values, status, arena)?;
        super::propagate(b, status, result);
        match returned {
            Wire::Void => {}
            Wire::Int => stack.push(b.ins().ireduce(types::I32, word)),
            Wire::Float => {
                let bits = b.ins().ireduce(types::I32, word);
                stack.push(b.ins().bitcast(types::F32, MemFlagsData::new(), bits));
            }
            Wire::Double => stack.push(b.ins().bitcast(types::F64, MemFlagsData::new(), word)),
            Wire::Long | Wire::Str | Wire::Foreign => stack.push(word),
        }
        Ok(())
    }

    /// The table call itself: `fn(slot, receiver, arguments…, status, arena) -> i64`.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn host_word(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        slot: usize,
        receiver: Value,
        arguments: &[Wire],
        values: &[Value],
        status: Value,
        arena: Value,
    ) -> Result<Value> {
        let table = self.host.as_ref().ok_or("tabla del servidor")?.table;
        let table = self.module.declare_data_in_func(table, b.func);
        let table = b.ins().symbol_value(types::I64, table);
        let function = b.ins().load(
            types::I64,
            MemFlagsData::new(),
            table,
            i32::try_from(slot * 8).map_err(|_| "ranura")?,
        );
        let mut signature = self.module.make_signature();
        signature
            .params
            .extend((0..arguments.len() + 4).map(|_| AbiParam::new(types::I64)));
        signature.returns.push(AbiParam::new(types::I64));
        let signature = b.import_signature(signature);
        let slot = b.ins().iconst(types::I64, slot as i64);
        let mut words = vec![slot, receiver];
        for (&wire, &value) in arguments.iter().zip(values) {
            words.push(match wire {
                Wire::Int => b.ins().sextend(types::I64, value),
                Wire::Float => {
                    let bits = b.ins().bitcast(types::I32, MemFlagsData::new(), value);
                    b.ins().uextend(types::I64, bits)
                }
                Wire::Double => b.ins().bitcast(types::I64, MemFlagsData::new(), value),
                _ => value,
            });
        }
        words.extend([status, arena]);
        let call = b.ins().call_indirect(signature, function, &words);
        Ok(b.inst_results(call)[0])
    }

    /// `instanceof` of a host class asks the server, except for `null`, which is no instance;
    /// `checkcast` lets `null` pass and throws `ClassCastException` where the server says no.
    #[expect(clippy::too_many_arguments)]
    pub(super) fn host_instanceof(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        slot: usize,
        cast: bool,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
        (local, foreign): (&[i64], i64),
    ) -> Result<()> {
        let object = stack.pop().ok_or("pila vacía")?;
        let present = b.create_block();
        let ask = b.create_block();
        let done = b.create_block();
        b.append_block_param(done, types::I32);
        let no = b.ins().iconst(types::I32, i64::from(cast));
        b.ins().brif(object, present, &[], done, &[no.into()]);
        // The module's own objects answer here: those of its classes (or lambdas) that
        // implement the server's interface are instances; any other is none.
        b.switch_to_block(present);
        let class = b.ins().load(types::I64, MemFlagsData::new(), object, 0);
        let is_foreign = b.ins().icmp_imm_s(IntCC::Equal, class, foreign);
        let own = b.create_block();
        b.ins().brif(is_foreign, ask, &[], own, &[]);
        b.switch_to_block(own);
        let member = self.member(b, class, local)?;
        let member = b.ins().uextend(types::I32, member);
        b.ins().jump(done, &[member.into()]);
        b.switch_to_block(ask);
        let word = self.host_word(b, slot, object, &[], &[], status, arena)?;
        super::propagate(b, status, result);
        let answer = b.ins().ireduce(types::I32, word);
        b.ins().jump(done, &[answer.into()]);
        b.switch_to_block(done);
        let answer = b.block_params(done)[0];
        if cast {
            let fails = b.ins().icmp_imm_s(IntCC::Equal, answer, 0);
            let fail = b.create_block();
            let next = b.create_block();
            b.ins().brif(fails, fail, &[], next, &[]);
            b.switch_to_block(fail);
            self.cast_failed(b, object)?;
            super::throw(b, status, result, super::CLASS_CAST);
            b.switch_to_block(next);
            stack.push(object);
        } else {
            stack.push(answer);
        }
        Ok(())
    }
}

/// The host classes: the names `MINECRAFT_HOST` lists, `pumpkin/Host`, and the library classes
/// that extend or implement one, transitively. Against Minecraft's types, also every class of
/// Minecraft and Mojang's libraries the JAR names and no parsed class defines: those are
/// Pumpkin's. The JAR's own classes never are: one that extends a host class is hosted,
/// compiled with a server object as `this`.
pub(super) fn host_classes(
    parsed: &[ClassFile<'_>],
    own: &dyn Fn(&str) -> bool,
) -> BTreeSet<String> {
    let mut host: BTreeSet<String> = MINECRAFT_HOST
        .iter()
        .chain([&HOST_MARKER])
        .filter(|name| !own(name))
        .map(|&name| name.to_owned())
        .collect();
    if against_minecraft(&host) {
        // The JDK's files, which a mod reaches through Minecraft's level paths, and the log.
        // Unless the JAR brings the class, as the frontend's streams do (`STREAM_MODELS`).
        let brought: BTreeSet<&str> = parsed.iter().map(|class| &*class.this_class).collect();
        host.extend(
            SERVER_FILES
                .iter()
                .filter(|name| !brought.contains(*name))
                .map(|&name| name.to_owned()),
        );
        let defined: BTreeSet<String> = parsed
            .iter()
            .map(|class| class.this_class.to_string())
            .collect();
        host.extend(named_classes(parsed).into_iter().filter(|name| {
            (name.starts_with("net/minecraft/")
                || name.starts_with("com/mojang/")
                || name.starts_with("net/fabricmc/")
                // Forge Config API Port's API and the NeoForge config it carries, which the
                // host provides, and the Commons Lang `Pair` it returns.
                || name.starts_with("fuzs/forgeconfigapiport/")
                || name.starts_with("net/neoforged/")
                // Forge's FML, events and EventBus 7, which the host's bus serves as NeoForge's.
                || name.starts_with("net/minecraftforge/")
                || name.starts_with("org/apache/commons/lang3/")
                // Collective's API, which the host provides for the pinned library.
                || name.starts_with("com/natamus/collective")
                // Bukkit's, Spigot's and Paper's API with the Adventure and BungeeCord chat
                // libraries Paper ships, which the host serves to the plugins.
                || BUKKIT_PLATFORM.iter().any(|prefix| name.starts_with(prefix))
                || name.starts_with(SERVER_SCRIPTING))
                && !defined.contains(name)
                && !own(name)
        }));
    }
    loop {
        let before = host.len();
        for class in parsed {
            let name = class.this_class.to_string();
            if host.contains(&name) || own(&name) {
                continue;
            }
            let mut parents = class
                .super_class
                .iter()
                .map(|parent| parent.to_string())
                .chain(class.interfaces.iter().map(|parent| parent.to_string()));
            if parents.any(|parent| host.contains(&parent)) {
                host.insert(name);
            }
        }
        if host.len() == before {
            return host;
        }
    }
}

/// The JAR's classes whose superclass chain reaches a host class, and that declare no instance
/// field: their objects are the server's. `fields_on_server`: one with instance fields is hosted
/// too, the server keeping its fields (`get.` and `set.`), as for NeoForge's blocks and block
/// entities, whose constructors `mixins::hosted_constructors` hands the server.
pub(super) fn hosted_classes(
    parsed: &[ClassFile<'_>],
    host: &BTreeSet<String>,
    server_mixins: &BTreeSet<String>,
    fields_on_server: bool,
) -> BTreeSet<String> {
    use cafebabe::FieldAccessFlags;
    // A server mixin is part of its target: its fields are the server's, kept on the object.
    let mut hosted = server_mixins.clone();
    let own_interfaces = super::mixins::jar_interface_names(parsed);
    // A Fabric entrypoint's object is the loader's, which calls `onInitialize` on it.
    hosted.extend(
        parsed
            .iter()
            .filter(|class| {
                // An interface that extends `ModInitializer`, as a library's mod base, is the
                // JAR's: its implementations are what the loader makes.
                !class
                    .access_flags
                    .contains(cafebabe::ClassAccessFlags::INTERFACE)
                    && class.super_class.as_deref() == Some("java/lang/Object")
                    && class.interfaces.iter().any(|interface| {
                        matches!(
                            &**interface,
                            "net/fabricmc/api/ModInitializer"
                                | "net/fabricmc/api/DedicatedServerModInitializer"
                        ) && host.contains(&**interface)
                    })
                    && class
                        .fields
                        .iter()
                        .all(|field| field.access_flags.contains(FieldAccessFlags::STATIC))
                    // One that implements an interface of the JAR is the module's
                    // (`mixins::entry_runners`).
                    && !class.interfaces.iter().any(|interface| own_interfaces.contains(&**interface))
            })
            .map(|class| class.this_class.to_string()),
    );
    loop {
        let before = hosted.len();
        for class in parsed {
            let name = class.this_class.to_string();
            let parent = class.super_class.as_deref().unwrap_or_default();
            if !host.contains(&name)
                && !hosted.contains(&name)
                && (host.contains(parent) || hosted.contains(parent))
                && (fields_on_server
                    || class
                        .fields
                        .iter()
                        .all(|field| field.access_flags.contains(FieldAccessFlags::STATIC)))
            {
                hosted.insert(name);
            }
        }
        if hosted.len() == before {
            return hosted;
        }
    }
}

/// The hosted classes whose every constructor is `super(arguments)`, in order: the server makes
/// their objects with the superclass's constructor and keeps the class, whose methods compile.
/// `chained`: a class that a hosted subclass which is not constructible extends is not either:
/// its constructor runs compiled on the object the subclass's `pumpkin$new` makes.
pub(super) fn constructible(
    parsed: &[ClassFile<'_>],
    hosted: &BTreeSet<String>,
    chained: bool,
) -> BTreeSet<String> {
    let mut found = constructible_alone(parsed, hosted);
    while chained {
        let parents: BTreeSet<String> = parsed
            .iter()
            .filter(|class| hosted.contains(&*class.this_class) && !found.contains(&*class.this_class))
            .filter_map(|class| class.super_class.as_deref().map(str::to_owned))
            .collect();
        let before = found.len();
        found.retain(|class| !parents.contains(class));
        if found.len() == before {
            break;
        }
    }
    found
}

fn constructible_alone(
    parsed: &[ClassFile<'_>],
    hosted: &BTreeSet<String>,
) -> BTreeSet<String> {
    parsed
        .iter()
        .filter(|class| hosted.contains(&*class.this_class))
        .filter(|class| {
            let parent = class.super_class.as_deref().unwrap_or_default();
            let mut constructors = class
                .methods
                .iter()
                .filter(|method| method.name == "<init>")
                .peekable();
            constructors.peek().is_some()
                && constructors.all(|method| {
                    let Ok(body) = super::unique_code_body(method) else {
                        return false;
                    };
                    let Some(code) = body.bytecode.as_ref() else {
                        return false;
                    };
                    let descriptor = method.descriptor.to_string();
                    let Some((parameters, _)) = super::descriptor_tokens(&descriptor) else {
                        return false;
                    };
                    let mut ops = code.opcodes.iter().map(|(_, op)| op);
                    if !matches!(ops.next(), Some(Opcode::Aload(0))) {
                        return false;
                    }
                    let mut slot = 1_u16;
                    for parameter in &parameters {
                        let loaded = match ops.next() {
                            Some(
                                Opcode::Aload(at)
                                | Opcode::Iload(at)
                                | Opcode::Lload(at)
                                | Opcode::Fload(at)
                                | Opcode::Dload(at),
                            ) => *at,
                            _ => return false,
                        };
                        if loaded != slot {
                            return false;
                        }
                        slot += if matches!(parameter.as_str(), "J" | "D") {
                            2
                        } else {
                            1
                        };
                    }
                    matches!(
                        ops.next(),
                        Some(Opcode::Invokespecial(call))
                            if call.class_name == parent
                                && call.name_and_type.name == "<init>"
                                && call.name_and_type.descriptor == descriptor
                    ) && matches!(ops.next(), Some(Opcode::Return))
                        && ops.next().is_none()
                })
        })
        .map(|class| class.this_class.to_string())
        .collect()
}

/// The classes the code of `parsed` names: owners of the members it uses, the types it makes,
/// tests and casts, and those of its descriptors.
fn named_classes(parsed: &[ClassFile<'_>]) -> BTreeSet<String> {
    use cafebabe::constant_pool::ObjectArrayType;
    let mut names = BTreeSet::new();
    let mut descriptor = |text: &str| {
        let mut rest = text;
        while let Some(at) = rest.find('L') {
            let Some((name, after)) = rest[at + 1..].split_once(';') else {
                break;
            };
            names.insert(name.to_owned());
            rest = after;
        }
    };
    for class in parsed {
        for parent in class.super_class.iter().chain(&class.interfaces) {
            descriptor(&format!("L{parent};"));
        }
        // The owners of method references, as `LongArrayTag::new`.
        for attribute in &class.attributes {
            if let cafebabe::attributes::AttributeData::BootstrapMethods(entries) = &attribute.data {
                for argument in entries.iter().flat_map(|entry| &entry.arguments) {
                    if let cafebabe::constant_pool::BootstrapArgument::MethodHandle(handle) = argument {
                        descriptor(&format!("L{};", handle.class_name));
                        descriptor(&handle.member_ref.descriptor);
                    }
                }
            }
        }
        for field in &class.fields {
            descriptor(&field.descriptor.to_string());
        }
        for method in &class.methods {
            descriptor(&method.descriptor.to_string());
            let Ok(body) = super::unique_code_body(method) else {
                continue;
            };
            let Some(code) = body.bytecode.as_ref() else {
                continue;
            };
            for (_, opcode) in &code.opcodes {
                match opcode {
                    Opcode::Invokevirtual(member)
                    | Opcode::Invokespecial(member)
                    | Opcode::Invokestatic(member)
                    | Opcode::Invokeinterface(member, _)
                    | Opcode::Getfield(member)
                    | Opcode::Putfield(member)
                    | Opcode::Getstatic(member)
                    | Opcode::Putstatic(member) => {
                        descriptor(&format!("L{};", member.class_name));
                        descriptor(&member.name_and_type.descriptor);
                    }
                    Opcode::Ldc(cafebabe::constant_pool::Loadable::ClassInfo(class))
                    | Opcode::LdcW(cafebabe::constant_pool::Loadable::ClassInfo(class))
                        if !class.starts_with('[') =>
                    {
                        descriptor(&format!("L{class};"));
                    }
                    Opcode::New(class)
                    | Opcode::Checkcast(ObjectArrayType::BinaryName(class))
                    | Opcode::Instanceof(ObjectArrayType::BinaryName(class))
                    | Opcode::Anewarray(ObjectArrayType::BinaryName(class)) => {
                        descriptor(&format!("L{class};"));
                    }
                    _ => {}
                }
            }
        }
    }
    names
}
