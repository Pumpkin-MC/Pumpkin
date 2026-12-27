//! General AOT frontend for static methods over Java primitives: every such method of a JAR whose
//! body stays within arithmetic, conversions, comparisons, branches, loops, stack moves and calls
//! to other compiled methods or `java.lang.Math`, with Java's exact semantics.
//!
//! Each compiled method is exported as `extern "C" fn(args: *const i64, out: *mut i64) -> i32`:
//! arguments and the result travel as raw Java bits widened to 64 bits, and the status is 0 for a
//! returned value or 1 for an `ArithmeticException`.

use super::{bytecode::unique_code_body, native};
use crate::Result;
use cafebabe::{
    ClassFile, MethodAccessFlags, MethodInfo,
    bytecode::Opcode,
    constant_pool::{LiteralConstant, Loadable, MemberRef, ObjectArrayType},
    descriptors::{FieldType, ReturnDescriptor},
};
use cranelift_codegen::ir::{
    AbiParam, Block, InstBuilder, MemFlagsData, Signature, StackSlotData, StackSlotKind, Type,
    UserFuncName, Value,
    condcodes::{FloatCC, IntCC},
    immediates::{Ieee32, Ieee64},
    types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_module::{FuncId, Linkage, Module};
use cranelift_object::ObjectModule;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[path = "general_boxes.rs"]
mod boxes;
#[path = "general_collections.rs"]
pub(crate) mod collections;
#[path = "general_exceptions.rs"]
mod exceptions;
#[path = "general_fold.rs"]
mod fold;
#[path = "general_host.rs"]
pub(super) mod host;
pub use host::BUKKIT_PLATFORM;
#[path = "general_library.rs"]
mod library;
#[path = "general_maps.rs"]
mod maps;
#[path = "general_mixins.rs"]
mod mixins;
#[path = "general_objects.rs"]
mod objects;
#[path = "general_records.rs"]
mod records;
#[path = "general_strings.rs"]
mod strings;

/// Java computational type of a value: `Int` also carries `boolean`, `byte`, `char` and `short`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Int,
    Long,
    Float,
    Double,
    /// A reference to an object of a plain class (see `Plain`), or null.
    Ref,
    /// The result of a `void` method.
    Void,
}

impl Kind {
    fn of(field: &FieldType<'_>, plain: &Plain) -> Option<Self> {
        Some(match field {
            FieldType::Boolean
            | FieldType::Byte
            | FieldType::Char
            | FieldType::Short
            | FieldType::Integer => Self::Int,
            FieldType::Long => Self::Long,
            FieldType::Float => Self::Float,
            FieldType::Double => Self::Double,
            FieldType::Object(name) => {
                return plain.is_reference(name).then_some(Self::Ref);
            }
        })
    }

    const fn ty(self) -> Type {
        match self {
            Self::Int => types::I32,
            Self::Float => types::F32,
            Self::Double => types::F64,
            Self::Long | Self::Ref | Self::Void => types::I64,
        }
    }

    const fn wide(self) -> bool {
        matches!(self, Self::Long | Self::Double)
    }
}

/// A descriptor's kind: arrays of primitives or of plain classes, at any depth, are references.
/// `kind_of`, with a class the frontend does not model as an opaque reference: see
/// `method_kinds`.
fn opaque_kind(
    descriptor: &cafebabe::descriptors::FieldDescriptor<'_>,
    plain: &Plain,
) -> Option<Kind> {
    kind_of(descriptor, plain).or(Some(Kind::Ref))
}

fn kind_of(descriptor: &cafebabe::descriptors::FieldDescriptor<'_>, plain: &Plain) -> Option<Kind> {
    let element = Kind::of(&descriptor.field_type, plain)?;
    Some(if descriptor.dimensions > 0 {
        Kind::Ref
    } else {
        element
    })
}

/// The tag of an array of a class the frontend does not model, after the elements' tags.
const OPAQUE_TAG: i64 = Element::Ref as i64 + 2;
/// The tag of an array of references made by `anewarray` of a class the module knows:
/// `TYPED_BASE` plus the class id, so a cast to that class's array can be checked. Any other
/// array of references keeps the reference tag, whose element type the module does not know.
pub(super) const TYPED_BASE: i64 = 1 << 16;

/// An array element: its size, how it loads and stores, and the tag in the array header.
#[derive(Clone, Copy)]
enum Element {
    Boolean,
    Byte,
    Char,
    Short,
    Int,
    Long,
    Float,
    Double,
    Ref,
}

impl Element {
    const fn size(self) -> i64 {
        match self {
            Self::Boolean | Self::Byte => 1,
            Self::Char | Self::Short => 2,
            Self::Int | Self::Float => 4,
            Self::Long | Self::Double | Self::Ref => 8,
        }
    }
}

/// Array header: the length at offset 0 and the element tag plus one at 4, so the header never
/// equals an object's class id; elements start at 8.
const ARRAY_HEADER: i32 = 8;

/// A compiled method as the module exports it.
#[derive(Clone, Debug)]
pub struct Export {
    pub symbol: String,
    pub class: String,
    pub name: String,
    pub descriptor: String,
    pub parameters: Vec<Kind>,
    pub result: Kind,
}

/// What a class is to the collector (`general_heap`): a store into a modelled collection may be in an array, a
/// node or a collection it is made of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    Plain,
    Collection,
    Node,
}

/// The compiled module and why the other static primitive methods were left out.
pub struct Compiled {
    pub object: Vec<u8>,
    pub exports: Vec<Export>,
    pub rejected: BTreeMap<String, usize>,
    /// Class ids, which a `THROWN` status reports in the result slot.
    pub classes: BTreeMap<i64, String>,
    /// The server's methods by table slot: class, name and descriptor.
    pub host_slots: BTreeMap<usize, (String, String, String)>,
    /// Each lambda class's id, the static method it calls and how many values it captures,
    /// which lie after its header: the server runs a lambda the module hands it this way.
    pub lambdas: Vec<(i64, Key, usize)>,
    /// Each hosted class, its superclass and the JAR's interfaces it implements: the server
    /// answers a type test of its objects against one (`instanceof.hosted`).
    pub hosted_interfaces: BTreeMap<String, (String, BTreeSet<String>)>,
    /// The id, bytes and field offsets of Minecraft's classes compiled with the mods and of
    /// `Enum`, whose objects the server makes and reads.
    pub layouts: BTreeMap<String, (i64, i32, BTreeMap<String, i32>)>,
    /// Each class's id, the bytes of its objects and its shape for `general_heap`.
    pub sizes: BTreeMap<i64, (i32, Shape)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MathCall {
    AbsInt,
    AbsLong,
    AbsFloat,
    AbsDouble,
    MinInt,
    MaxInt,
    MinLong,
    MaxLong,
    MinFloat,
    MaxFloat,
    MinDouble,
    MaxDouble,
    FloorDivInt,
    FloorModInt,
    FloorDivLong,
    FloorModLong,
    Sqrt,
}

fn math_call(member: &MemberRef<'_>) -> Option<MathCall> {
    if member.class_name != "java/lang/Math" && member.class_name != "java/lang/StrictMath" {
        return None;
    }
    Some(
        match (
            member.name_and_type.name.as_ref(),
            member.name_and_type.descriptor.as_ref(),
        ) {
            ("abs", "(I)I") => MathCall::AbsInt,
            ("abs", "(J)J") => MathCall::AbsLong,
            ("abs", "(F)F") => MathCall::AbsFloat,
            ("abs", "(D)D") => MathCall::AbsDouble,
            ("min", "(II)I") => MathCall::MinInt,
            ("max", "(II)I") => MathCall::MaxInt,
            ("min", "(JJ)J") => MathCall::MinLong,
            ("max", "(JJ)J") => MathCall::MaxLong,
            ("min", "(FF)F") => MathCall::MinFloat,
            ("max", "(FF)F") => MathCall::MaxFloat,
            ("min", "(DD)D") => MathCall::MinDouble,
            ("max", "(DD)D") => MathCall::MaxDouble,
            ("floorDiv", "(II)I") => MathCall::FloorDivInt,
            ("floorMod", "(II)I") => MathCall::FloorModInt,
            ("floorDiv", "(JJ)J") => MathCall::FloorDivLong,
            ("floorMod", "(JJ)J") => MathCall::FloorModLong,
            // Correctly rounded in both classes, so the hardware square root matches.
            ("sqrt", "(D)D") => MathCall::Sqrt,
            _ => return None,
        },
    )
}

const fn math_signature(call: MathCall) -> (&'static [Kind], Kind) {
    use Kind::{Double, Float, Int, Long};
    match call {
        MathCall::AbsInt => (&[Int], Int),
        MathCall::AbsLong => (&[Long], Long),
        MathCall::AbsFloat => (&[Float], Float),
        MathCall::AbsDouble | MathCall::Sqrt => (&[Double], Double),
        MathCall::MinInt | MathCall::MaxInt | MathCall::FloorDivInt | MathCall::FloorModInt => {
            (&[Int, Int], Int)
        }
        MathCall::MinLong | MathCall::MaxLong | MathCall::FloorDivLong | MathCall::FloorModLong => {
            (&[Long, Long], Long)
        }
        MathCall::MinFloat | MathCall::MaxFloat => (&[Float, Float], Float),
        MathCall::MinDouble | MathCall::MaxDouble => (&[Double, Double], Double),
    }
}

struct Candidate<'a, 'bytes> {
    class: String,
    method: &'a MethodInfo<'bytes>,
    parameters: Vec<Kind>,
    result: Kind,
    code: &'a [(usize, Opcode<'bytes>)],
    max_locals: u16,
    handlers: Vec<exceptions::Handler>,
}

/// Class, method name and descriptor.
type Key = (String, String, String);

/// How `putfield` narrows an `int` into a smaller field, as the JVM does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Narrow {
    None,
    Boolean,
    Byte,
    Char,
    Short,
}

struct Layout {
    size: i32,
    fields: HashMap<String, (Kind, Narrow, i32)>,
}

/// Classes whose objects the frontend allocates in a per-call arena: they extend `Object` or
/// another such class, run no `<clinit>` and have only primitive or plain-class instance fields.
/// Every object starts with its class id, which virtual calls, `instanceof` and `checkcast`
/// read; as entry points take and return primitives, every object dies when the call returns.
#[derive(Default)]
struct Plain {
    /// `wire_types` and `object_wire_types`, once made.
    wire_types: std::cell::OnceCell<BTreeSet<String>>,
    object_wire_types: std::cell::OnceCell<BTreeSet<String>>,
    /// The methods the lambdas call and whether each takes its receiver, for `entry_point`.
    lambda_targets: std::cell::OnceCell<HashSet<(Key, bool)>>,
    /// What `family` found, first asked by `host::host_interfaces`, which fills no more ids.
    families: std::cell::RefCell<HashMap<String, Vec<i64>>>,
    /// What `collections::foreign_implementors` answers from.
    foreign_implemented: std::cell::OnceCell<HashSet<String>>,
    classes: HashMap<String, Layout>,
    /// Class ids from 1, so a zeroed header is never a class.
    ids: HashMap<String, i64>,
    /// The superclass of each class whose superclass is plain too.
    supers: HashMap<String, String>,
    concrete: BTreeSet<String>,
    /// Declared instance methods with a body, and which of them are private.
    methods: BTreeSet<Key>,
    private: BTreeSet<Key>,
    /// Interfaces a plain class or lambda implements, or that the JAR declares: references
    /// whose objects are always plain, since entry points take primitives.
    interfaces: BTreeSet<String>,
    /// Every interface of each class, through superclasses and superinterfaces.
    implements: HashMap<String, BTreeSet<String>>,
    /// Direct superinterfaces of each JAR interface.
    superinterfaces: HashMap<String, Vec<String>>,
    /// `LambdaMetafactory` call sites by class and bootstrap index.
    lambdas: HashMap<(String, u16, String), Lambda>,
    /// Interfaces of the server, and the table slot of each of their methods called.
    foreign: BTreeSet<String>,
    /// Interfaces of the JARs that module classes implement and the server may also pass:
    /// a call on one dispatches on the receiver, and a server object's goes to the table.
    mixed: BTreeSet<String>,
    /// Minecraft's entity classes compiled with a mod (`remap::official`), whose objects are the
    /// module's or the server's, as a `LivingEntity` is a mod's creature or a player: a call or
    /// a field of a server object goes to the table.
    shared: BTreeSet<String>,
    host_slots: BTreeMap<Key, usize>,
    /// The JAR's classes that extend a host class: their objects are the server's.
    hosted: BTreeSet<String>,
    /// The JAR's classes (not interfaces) that are neither plain nor hosted: neither the module
    /// nor the server can make their objects, so nothing in a run is one.
    unmade: BTreeSet<String>,
    /// The JAR's interfaces.
    jar_interfaces: BTreeSet<String>,
    /// The hosted classes whose constructors only call their superclass's: the server makes
    /// their objects, as XP Tome's items.
    constructible: BTreeSet<String>,
    /// The instance methods hosted classes declare, which compile: a call naming the class
    /// that declares one runs it, as no other hosted class overrides it.
    hosted_methods: BTreeSet<Key>,
    /// The static methods hosted classes declare.
    hosted_statics: BTreeSet<Key>,
    /// Those a hosted class declares again over another's: the server, which knows an object's
    /// class, runs its own.
    redefined: BTreeSet<Key>,
    /// The superclass of each hosted class, and the JAR's interfaces it implements.
    hosted_supers: HashMap<String, String>,
    hosted_implements: HashMap<String, BTreeSet<String>>,
    /// The mixins whose target is a server class, which are hosted on it, and their
    /// interfaces, which the server's objects implement.
    server_mixins: BTreeSet<String>,
    mixin_interfaces: BTreeSet<String>,
    /// A NeoForge group: the server installs it and runs its lambdas and `@SubscribeEvent`
    /// methods, which `IEventBus.register` names by reflection.
    neoforge: bool,
    /// A Fabric code mod the server runs by its entrypoints: it runs its lambdas too.
    installed: bool,
    subscribers: BTreeSet<Key>,
    /// Server classes, as Minecraft's world types: every use of one goes through the table.
    host_classes: BTreeSet<String>,
    /// The JAR's interfaces whose default and private methods compile.
    defaults: BTreeSet<String>,
    /// `StringConcatFactory` call sites by class and bootstrap index.
    /// Keyed by class, bootstrap index and descriptor: javac shares one bootstrap entry
    /// between concatenations of the same recipe and different argument types.
    concats: HashMap<(String, u16, String), Vec<strings::Piece>>,
    /// The concrete classes whose superclass chain has each class: what a virtual call on it
    /// may reach. Lambdas extend `Object`, so it holds once they are added.
    instances: HashMap<String, Vec<String>>,
    /// The concrete classes implementing each interface, lambdas included.
    implementors: HashMap<String, Vec<String>>,
    /// The instance methods by name and descriptor: what a call through `Object` may reach.
    by_signature: HashMap<(String, String), Vec<Key>>,
    /// `ObjectMethods.bootstrap` sites of records.
    records: HashMap<(String, u16, String), records::Site>,
}

/// A lambda or method reference: a synthetic plain class whose fields hold the captured values
/// and whose interface method calls `target` with them before its own arguments.
struct Lambda {
    class: String,
    method: Key,
    captured: Vec<Kind>,
    parameters: Vec<Kind>,
    result: Kind,
    target: Key,
    /// The target takes the receiver as its first value.
    instance: bool,
    /// `Class::new`: the class whose object the lambda makes, before calling `<init>`.
    construct: Option<String>,
    /// The box each interface argument unboxes from, for a primitive target parameter.
    unbox: Vec<Option<boxes::BoxType>>,
    /// The box a primitive target result goes into.
    rebox: Option<boxes::BoxType>,
}

/// An object's class id, before its fields.
const OBJECT_HEADER: i32 = 8;

impl Plain {
    /// Gives `class` an id of its own, unless a class of the JAR already brought it one.
    fn identify(&mut self, class: String) {
        let next = self.ids.len() as i64 + 1;
        if let Some(id) = self.ids.insert(class.clone(), next) {
            self.ids.insert(class, id);
        }
    }

    /// Whether nothing in a run can be an instance of a class or interface of the JAR: a class
    /// neither the module nor the server can make, or an interface that none of the module's
    /// classes or lambdas, hosted classes or server mixins implements.
    fn no_instances(&self, name: &str) -> bool {
        name == "java/lang/Void"
            || self.unmade.contains(name)
            || (self.jar_interfaces.contains(name)
                && self.implementors.get(name).is_none_or(Vec::is_empty)
                && !self.implements.values().any(|all| all.contains(name))
                && !self.hosted_implements.values().any(|all| all.contains(name))
                && !self.mixin_interfaces.contains(name)
                && !self.mixed.contains(name))
    }

    /// `class` and its plain superclasses, nearest first.
    fn chain<'s>(&'s self, class: &'s str) -> impl Iterator<Item = &'s str> + 's {
        std::iter::successors(Some(class), |class| {
            self.supers.get(*class).map(String::as_str)
        })
    }

    /// The one method every concrete receiver of `class` selects, as a method reference
    /// binds without dispatch only then.
    /// Only for a class: a lambda may implement an interface with its own method.
    fn single_target(&self, class: &str, name: &str, descriptor: &str) -> Option<Key> {
        if !self.classes.contains_key(class) {
            return None;
        }
        let mut found: Option<Key> = None;
        for receiver in self.instances.get(class)? {
            let target = self.resolve(receiver, name, descriptor)?;
            if found.as_ref().is_some_and(|known| *known != target) {
                return None;
            }
            found = Some(target);
        }
        found
    }

    fn index_instances(&mut self) {
        let mut instances: HashMap<String, Vec<String>> = HashMap::new();
        let mut implementors: HashMap<String, Vec<String>> = HashMap::new();
        for receiver in &self.concrete {
            for ancestor in self.chain(receiver) {
                instances
                    .entry(ancestor.to_owned())
                    .or_default()
                    .push(receiver.clone());
            }
            for interface in self.implements.get(receiver).into_iter().flatten() {
                implementors
                    .entry(interface.clone())
                    .or_default()
                    .push(receiver.clone());
            }
        }
        let mut by_signature: HashMap<(String, String), Vec<Key>> = HashMap::new();
        for key in &self.methods {
            by_signature
                .entry((key.1.clone(), key.2.clone()))
                .or_default()
                .push(key.clone());
        }
        self.instances = instances;
        self.implementors = implementors;
        self.by_signature = by_signature;
    }

    /// The method Java selects on an object of `class`, if a plain class declares it.
    /// The class chain first; then, as Java, the default method of the class's interfaces,
    /// left out when several interfaces declare one.
    fn resolve(&self, class: &str, name: &str, descriptor: &str) -> Option<Key> {
        let key = |owner: &str| (owner.to_owned(), name.to_owned(), descriptor.to_owned());
        if let Some(found) = self
            .chain(class)
            .map(key)
            .find(|found| self.methods.contains(found))
        {
            return Some(found);
        }
        if let Some(interfaces) = self.implements.get(class) {
            let mut defaults = interfaces
                .iter()
                .map(|interface| key(interface))
                .filter(|found| self.methods.contains(found));
            let first = defaults.next()?;
            return defaults.next().is_none().then_some(first);
        }
        // For an interface (`Interface.super.m()`), resolve the unique maximally-specific
        // superinterface default method.
        let mut queue = std::collections::VecDeque::from(
            self.superinterfaces.get(class).cloned().unwrap_or_default(),
        );
        let mut seen = BTreeSet::new();
        let mut candidates = Vec::new();
        while let Some(interface) = queue.pop_front() {
            if !seen.insert(interface.clone()) {
                continue;
            }
            let found = key(&interface);
            if self.methods.contains(&found) {
                candidates.push(found);
            }
            if let Some(parents) = self.superinterfaces.get(&interface) {
                queue.extend(parents.iter().cloned());
            }
        }
        if candidates.len() > 1 {
            let has_ancestor = |sub: &str, target: &str| -> bool {
                let mut stack = self.superinterfaces.get(sub).cloned().unwrap_or_default();
                let mut visited = BTreeSet::new();
                while let Some(parent) = stack.pop() {
                    if parent == target {
                        return true;
                    }
                    if visited.insert(parent.clone())
                        && let Some(grandparents) = self.superinterfaces.get(&parent)
                    {
                        stack.extend(grandparents.iter().cloned());
                    }
                }
                false
            };
            let all = candidates.clone();
            candidates.retain(|c| !all.iter().any(|other| other.0 != c.0 && has_ancestor(&other.0, &c.0)));
        }
        (candidates.len() == 1).then(|| candidates.into_iter().next().expect("candidato"))
    }

    /// The types that cross to the server as its objects: the server checks that an `Object`,
    /// an `Iterable` or an `Iterator` it receives is one of its wrappers.
    /// Read once per call site, so it is made once: `host::host_interfaces`, its first reader,
    /// is the last to fill what it is made of.
    fn wire_types(&self) -> &BTreeSet<String> {
        self.wire_types.get_or_init(|| self.make_wire_types())
    }

    /// `wire_types` and `Object`, which crosses to the server as `equals`'s argument does.
    fn object_wire_types(&self) -> &BTreeSet<String> {
        self.object_wire_types.get_or_init(|| {
            let mut types = self.wire_types().clone();
            types.insert("java/lang/Object".to_owned());
            types
        })
    }

    fn make_wire_types(&self) -> BTreeSet<String> {
        let mut types: BTreeSet<String> = self
            .foreign
            .iter()
            .chain(&self.hosted)
            .chain(&self.mixed)
            .cloned()
            .collect();
        if !self.host_classes.is_empty() {
            types.extend(
                [
                    "java/lang/Object",
                    "java/lang/Iterable",
                    "java/util/Iterator",
                    "java/util/Set",
                ]
                .map(String::from),
            );
        }
        if host::against_minecraft(&self.host_classes) {
            types.insert("java/lang/Comparable".to_owned());
            // Who asks for a block's shape, which the server's shapes do not read.
            types.insert("net/minecraft/world/phys/shapes/CollisionContext".to_owned());
            // The module's lists, which a server slot fills through the runtime, as the pieces
            // of an End city's layout.
            types.insert("java/util/List".to_owned());
            // A host field of it keeps its name (`plain_collections` renames the calls on it).
            types.insert("it/unimi/dsi/fastutil/objects/ObjectArrayList".to_owned());
            // A plugin's maps, which its fields on the server's object keep.
            types.insert("java/util/Map".to_owned());
            // The module's streams, optionals and collections, which a server slot makes or
            // reads through the runtime, as an NBT list's.
            // An `EnumSet` the server gives is one of the module's lists, which the module's
            // code uses as a `Collection` (see `collection_calls`).
            types.extend(
                [
                    "java/util/stream/Stream",
                    "java/util/Optional",
                    "java/util/Collection",
                    "java/util/EnumSet",
                ]
                .map(String::from),
            );
            // The module's lambdas, which the server runs through their target: see `lambdas`.
            types.extend(
                [
                    "java/util/function/Predicate",
                    "java/util/function/Supplier",
                    "java/util/function/Function",
                    "java/util/function/Consumer",
                    "java/util/function/BiConsumer",
                    "java/util/function/ToIntFunction",
                    "java/util/function/IntFunction",
                    "java/util/function/UnaryOperator",
                    "java/lang/Runnable",
                ]
                .map(String::from),
            );
            // The module's own objects, which a server mixin's field keeps on the server's
            // object for the module; the server hands them back untouched.
            types.extend(
                self.classes
                    .keys()
                    .filter(|name| name.as_str() != strings::STRING)
                    .cloned(),
            );
        }
        types
    }

    fn is_reference(&self, name: &str) -> bool {
        name == "java/lang/Object"
            || self.classes.contains_key(name)
            || self.interfaces.contains(name)
            || self.foreign.contains(name)
            || self.hosted.contains(name)
    }

    /// Whether objects of `class` are instances of `of`, a class or an interface.
    fn is_a(&self, class: &str, of: &str) -> bool {
        self.chain(class).any(|owner| owner == of)
            || self
                .implements
                .get(class)
                .is_some_and(|all| all.contains(of))
    }

    /// Ids of `class` and its subclasses, or of an interface's implementations.
    fn family(&self, class: &str) -> Vec<i64> {
        if let Some(known) = self.families.borrow().get(class) {
            return known.clone();
        }
        let mut family: Vec<i64> = self
            .ids
            .iter()
            .filter(|(other, _)| self.is_a(other, class))
            .map(|(_, &id)| id)
            .collect();
        family.sort_unstable();
        self.families
            .borrow_mut()
            .insert(class.to_owned(), family.clone());
        family
    }

    /// The concrete classes whose objects are instances of `name`, a class or an interface.
    fn receivers<'s>(&'s self, name: &str) -> impl Iterator<Item = &'s String> + 's {
        let subclasses = self.instances.get(name).into_iter().flatten();
        let implementors = self.implementors.get(name).into_iter().flatten();
        subclasses.chain(implementors)
    }

    /// The methods an instance call can reach, with the class ids that select each one; one
    /// target means a static call. `None` when some receiver class lacks a compiled body.
    /// The method a call on a hosted class runs: the one the class declares, when no hosted
    /// subclass declares it too, so no other object overrides it.
    fn hosted_target(&self, member: &MemberRef<'_>) -> Option<Key> {
        let key = member_key(member);
        let below = |class: &str| {
            std::iter::successors(self.hosted_supers.get(class), |parent| {
                self.hosted_supers.get(parent.as_str())
            })
            .any(|parent| *parent == key.0)
        };
        // A constructor is not inherited: `super(...)` and `this(...)` name the one they run.
        if key.1 == "<init>" {
            return self.hosted_methods.contains(&key).then_some(key);
        }
        let overridden = self
            .hosted_methods
            .iter()
            .any(|other| other.1 == key.1 && other.2 == key.2 && below(&other.0));
        (self.hosted_methods.contains(&key) && !overridden).then_some(key)
    }

    /// `super.m()` naming a hosted class that declares `m` or inherits it from another: that
    /// method, whatever its subclasses override, as `invokespecial` runs.
    fn hosted_special(&self, member: &MemberRef<'_>) -> Option<Key> {
        let (class, name, descriptor) = member_key(member);
        std::iter::successors(Some(&class), |class| self.hosted_supers.get(*class))
            .take(if name == "<init>" { 1 } else { usize::MAX })
            .map(|class| (class.clone(), name.clone(), descriptor.clone()))
            .find(|key| self.hosted_methods.contains(key))
    }

    fn dispatch(&self, member: &MemberRef<'_>, virtual_call: bool) -> Option<Vec<(Vec<i64>, Key)>> {
        let name = member.name_and_type.name.as_ref();
        let descriptor = member.name_and_type.descriptor.as_ref();
        let class = member.class_name.as_ref();
        if self.hosted.contains(class) {
            let target = if virtual_call { self.hosted_target(member) } else { self.hosted_special(member) };
            return target.map(|key| vec![(Vec::new(), key)]);
        }
        // An interface of the JAR whose only implementors are hosted classes, as a Fabric
        // entrypoint's: the method they all select, theirs or the interface's default. Not
        // `Interface.super.m()`, which runs the interface's own default.
        if virtual_call
            && !self.classes.contains_key(class)
            && self.implementors.get(class).is_none_or(Vec::is_empty)
        {
            let mut found: Option<Key> = None;
            for (hosted, interfaces) in &self.hosted_implements {
                if !interfaces.contains(class) {
                    continue;
                }
                let own = (hosted.clone(), name.to_owned(), descriptor.to_owned());
                let target = if self.hosted_methods.contains(&own) {
                    own
                } else {
                    let mut defaults = interfaces
                        .iter()
                        .map(|interface| {
                            (interface.clone(), name.to_owned(), descriptor.to_owned())
                        })
                        .filter(|key| self.methods.contains(key));
                    let first = defaults.next()?;
                    if defaults.next().is_some() {
                        return None;
                    }
                    first
                };
                if found.as_ref().is_some_and(|known| *known != target) {
                    return None;
                }
                found = Some(target);
            }
            if let Some(target) = found {
                return Some(vec![(Vec::new(), target)]);
            }
        }
        let declared = self.resolve(class, name, descriptor);
        if !virtual_call
            || declared
                .as_ref()
                .is_some_and(|key| self.private.contains(key))
        {
            return Some(vec![(Vec::new(), declared?)]);
        }
        let mut targets: BTreeMap<Key, Vec<i64>> = BTreeMap::new();
        // A class's chain, or an interface's implementors; both list concrete classes.
        let receivers: Vec<&String> = if self.classes.contains_key(class) {
            self.instances.get(class).into_iter().flatten().collect()
        } else {
            self.implementors.get(class).into_iter().flatten().collect()
        };
        for receiver in receivers {
            if class == "java/lang/Appendable"
                && name == "append"
                && receiver == strings::STRING_BUILDER
            {
                continue;
            }
            let Some(target) = self.resolve(receiver, name, descriptor) else {
                if std::env::var("PUMPKIN_AOT_TRACE").is_ok_and(|value| value == "dispatch") {
                    eprintln!("UNRESOLVED {class}.{name}{descriptor} on {receiver}");
                }
                return None;
            };
            targets.entry(target).or_default().push(self.ids[receiver]);
        }
        if targets.is_empty() {
            return None;
        }
        Some(targets.into_iter().map(|(key, ids)| (ids, key)).collect())
    }
}

/// A `LambdaMetafactory.metafactory` call site before its types are checked.
struct Site {
    at: (String, u16, String),
    interface: String,
    /// The `invokedynamic` descriptor: captured values to the interface.
    captured: String,
    method: (String, String),
    target: Key,
    target_kind: cafebabe::constant_pool::ReferenceKind,
    /// The interface method's types at this site, which say what boxes a primitive target
    /// unboxes and returns.
    instantiated: String,
}

/// The types of a descriptor, one token each (`I`, `Ljava/lang/Integer;`, `[I`…), and its
/// result.
fn descriptor_tokens(descriptor: &str) -> Option<(Vec<String>, String)> {
    let (parameters, result) = descriptor.strip_prefix('(')?.split_once(')')?;
    let mut tokens = Vec::new();
    let mut rest = parameters;
    while !rest.is_empty() {
        let dimensions = rest.len() - rest.trim_start_matches('[').len();
        let element = &rest[dimensions..];
        let length = if element.starts_with('L') {
            element.find(';')? + 1
        } else {
            1
        };
        tokens.push(rest[..dimensions + length].to_owned());
        rest = &rest[dimensions + length..];
    }
    Some((tokens, result.to_owned()))
}

/// The box `LambdaMetafactory` converts through, when `token` names one of `kind`.
fn adapted_box(token: &str, kind: Kind) -> Option<boxes::BoxType> {
    let class = token.strip_prefix('L')?.strip_suffix(';')?;
    boxes::BOXES
        .into_iter()
        .find(|candidate| candidate.class() == class && candidate.kind() == kind)
}

impl Site {
    fn lambda(&self, plain: &Plain) -> Option<Lambda> {
        use cafebabe::constant_pool::ReferenceKind;
        let (captured, _) = method_kinds(&self.captured)?;
        let (parameters, result) = method_kinds(&self.method.1)?;
        let (mut target_parameters, mut target_result) = method_kinds(&self.target.2)?;
        let mut target = self.target.clone();
        let mut construct = None;
        let instance = match self.target_kind {
            ReferenceKind::InvokeStatic => false,
            // Private bodies of lambdas that capture `this`: they bind without dispatch.
            // So do those of a hosted class, as a mixin's, which capture the server's object.
            ReferenceKind::InvokeSpecial
            | ReferenceKind::InvokeVirtual
            | ReferenceKind::InvokeInterface
                if plain.private.contains(&self.target)
                    || plain.hosted_methods.contains(&self.target) =>
            {
                target_parameters.insert(0, Kind::Ref);
                true
            }
            // `Type::method`, when every receiver runs the same method.
            ReferenceKind::InvokeVirtual | ReferenceKind::InvokeInterface => {
                target = plain.single_target(&self.target.0, &self.target.1, &self.target.2)?;
                target_parameters.insert(0, Kind::Ref);
                true
            }
            // `Type::new`: the lambda makes the object and returns it.
            ReferenceKind::NewInvokeSpecial if plain.concrete.contains(&self.target.0) => {
                construct = Some(self.target.0.clone());
                target_result = Kind::Ref;
                false
            }
            _ => return None,
        };
        // `LambdaMetafactory` unboxes a reference argument for a primitive parameter and boxes
        // a primitive result, through the boxes of the instantiated type; other conversions
        // stay out.
        if captured.len() + parameters.len() != target_parameters.len()
            || captured.iter().zip(&target_parameters).any(|(a, b)| a != b)
        {
            return None;
        }
        let (instantiated, instantiated_result) = descriptor_tokens(&self.instantiated)?;
        let mut unbox = Vec::new();
        for (index, &kind) in parameters.iter().enumerate() {
            let target = target_parameters[captured.len() + index];
            unbox.push(if kind == target {
                None
            } else if kind == Kind::Ref {
                Some(adapted_box(instantiated.get(index)?, target)?)
            } else {
                return None;
            });
        }
        let rebox = if result == target_result || result == Kind::Void {
            None
        } else if result == Kind::Ref {
            Some(adapted_box(&instantiated_result, target_result)?)
        } else {
            return None;
        };
        let class = format!("{}$$Lambda${}${}", self.at.0, self.at.1, self.at.2);
        Some(Lambda {
            method: (class.clone(), self.method.0.clone(), self.method.1.clone()),
            class,
            captured,
            parameters,
            result,
            target,
            instance,
            construct,
            unbox,
            rebox,
        })
    }
}

fn lambda_sites(parsed: &[ClassFile<'_>]) -> Vec<Site> {
    use cafebabe::attributes::AttributeData;
    use cafebabe::constant_pool::{BootstrapArgument, ReferenceKind};
    let mut sites = BTreeMap::new();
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
            let Ok(body) = unique_code_body(method) else {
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
                let Some(entry) = entries.get(usize::from(call.attr_index)) else {
                    continue;
                };
                let [
                    BootstrapArgument::MethodType(erased),
                    BootstrapArgument::MethodHandle(target),
                    BootstrapArgument::MethodType(instantiated),
                ] = entry.arguments.as_slice()
                else {
                    continue;
                };
                let descriptor = call.name_and_type.descriptor.to_string();
                let Some(interface) = descriptor
                    .rsplit_once(")L")
                    .and_then(|(_, name)| name.strip_suffix(';'))
                else {
                    continue;
                };
                if entry.method.class_name != "java/lang/invoke/LambdaMetafactory"
                    || entry.method.member_ref.name != "metafactory"
                    || !matches!(entry.method.kind, ReferenceKind::InvokeStatic)
                {
                    continue;
                }
                sites.entry(at.clone()).or_insert(Site {
                    at,
                    interface: interface.to_owned(),
                    captured: descriptor.clone(),
                    method: (call.name_and_type.name.to_string(), erased.to_string()),
                    target: (
                        target.class_name.to_string(),
                        target.member_ref.name.to_string(),
                        target.member_ref.descriptor.to_string(),
                    ),
                    target_kind: target.kind,
                    instantiated: instantiated.to_string(),
                });
            }
        }
    }
    sites.into_values().collect()
}

/// A method descriptor's parameter and result kinds. A class the frontend does not model is
/// an opaque reference: nothing compiled can make one, call it or cast to it, so it is null.
fn method_kinds(descriptor: &str) -> Option<(Vec<Kind>, Kind)> {
    let (parameters, result) = descriptor.strip_prefix('(')?.split_once(')')?;
    let mut kinds = Vec::new();
    let mut rest = parameters;
    let one = |rest: &mut &str| -> Option<Kind> {
        let dimensions = rest.len() - rest.trim_start_matches('[').len();
        *rest = &rest[dimensions..];
        let kind = match rest.as_bytes().first()? {
            b'Z' | b'B' | b'C' | b'S' | b'I' => Kind::Int,
            b'J' => Kind::Long,
            b'F' => Kind::Float,
            b'D' => Kind::Double,
            b'L' => {
                let (_, after) = rest[1..].split_once(';')?;
                *rest = after;
                return Some(Kind::Ref);
            }
            _ => return None,
        };
        *rest = &rest[1..];
        Some(if dimensions > 0 { Kind::Ref } else { kind })
    };
    while !rest.is_empty() {
        kinds.push(one(&mut rest)?);
    }
    let result = if result == "V" {
        Kind::Void
    } else {
        let mut rest = result;
        let kind = one(&mut rest)?;
        if !rest.is_empty() {
            return None;
        }
        kind
    };
    Some((kinds, result))
}

/// The JDK's interfaces a field may name like `Object`: what such a field holds is one of the
/// module's collections, maps or lambdas, never an object of the JDK's own classes.
fn jdk_interface(name: &str) -> bool {
    name.starts_with("java/util/function/")
        || matches!(
            name,
            "java/util/Map"
                | "java/util/concurrent/ConcurrentMap"
                | "java/util/List"
                | "java/util/Set"
                | "java/util/Collection"
                | "java/lang/Iterable"
                | "java/util/Iterator"
                | "java/util/Comparator"
                | "java/lang/Runnable"
                | "java/lang/CharSequence"
                | "java/lang/Appendable"
                | "java/lang/Comparable"
        )
}

fn plain_classes(
    parsed: &[ClassFile<'_>],
    host_classes: &BTreeSet<String>,
    server_mixins: &BTreeSet<String>,
    neoforge: bool,
) -> Plain {
    use cafebabe::{ClassAccessFlags, FieldAccessFlags};
    let by_name: HashMap<String, &ClassFile<'_>> = parsed
        .iter()
        .map(|class| (class.this_class.to_string(), class))
        .collect();
    let against_minecraft = host::against_minecraft(host_classes);
    // An interface of the JARs, like `Object`, can only stand for what the module makes.
    let interfaces: BTreeSet<String> = parsed
        .iter()
        .filter(|class| class.access_flags.contains(ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .collect();
    let mut names: BTreeSet<String> = parsed
        .iter()
        .filter(|class| {
            !class
                .access_flags
                .intersects(ClassAccessFlags::INTERFACE | ClassAccessFlags::ANNOTATION)
                && !server_mixins.contains(&*class.this_class)
        })
        .map(|class| class.this_class.to_string())
        .collect();
    loop {
        let before = names.len();
        let current = names.clone();
        names.retain(|name| {
            let class = by_name[name];
            // `Random`'s subclasses keep its generator in its modelled layout.
            let parent = class.super_class.as_deref().is_some_and(|parent| {
                parent == "java/lang/Object"
                    || current.contains(parent)
                    || exceptions::is_throwable(parent)
                    || parent == library::RANDOM
            });
            parent
                && class
                    .fields
                    .iter()
                    .filter(|field| !field.access_flags.contains(FieldAccessFlags::STATIC))
                    .all(|field| match &field.descriptor.field_type {
                        // Strings and boxes are immutable, so a field may keep one.
                        // shortcut: any other type would make 23 000 classes of Minecraft plain;
                        // the `<clinit>` chains of what its entry points touch then reach 33 000
                        // methods and the compilation takes over ten minutes. Widen it when
                        // generation is cheaper.
                        // `Object` holds what the module makes, as any modelled type does.
                        // Against the server's classes a field may also keep a server object,
                        // or anything an interface or a class the frontend does not model
                        // stands for: Minecraft is not compiled then, so no chain explodes.
                        FieldType::Object(other) => {
                            current.contains(&other.to_string())
                                || other.to_string() == strings::STRING
                                || boxes::BOXES
                                    .iter()
                                    .any(|kind| kind.class() == other.to_string())
                                || other.to_string() == "java/lang/Class"
                                || other.to_string() == "java/lang/Object"
                                || interfaces.contains(&other.to_string())
                                || jdk_interface(other)
                                || against_minecraft
                        }
                        _ => true,
                    })
        });
        if names.len() == before {
            break;
        }
    }
    let mut plain = Plain::default();
    for (index, name) in names.iter().enumerate() {
        let class = by_name[name];
        plain.classes.insert(
            name.clone(),
            Layout {
                size: 0,
                fields: HashMap::new(),
            },
        );
        plain.ids.insert(name.clone(), index as i64 + 1);
        if let Some(parent) = class
            .super_class
            .as_deref()
            .filter(|parent| {
                names.contains(*parent)
                    || exceptions::is_throwable(parent)
                    || *parent == library::RANDOM
            })
        {
            plain.supers.insert(name.clone(), parent.to_owned());
        }
        if !class.access_flags.contains(ClassAccessFlags::ABSTRACT) {
            plain.concrete.insert(name.clone());
        }
        for method in &class.methods {
            if method.name.starts_with('<') && method.name != "<init>"
                || method
                    .access_flags
                    .intersects(MethodAccessFlags::STATIC | MethodAccessFlags::ABSTRACT)
            {
                continue;
            }
            let key = (
                name.clone(),
                method.name.to_string(),
                method.descriptor.to_string(),
            );
            if method.access_flags.contains(MethodAccessFlags::PRIVATE) {
                plain.private.insert(key.clone());
            }
            plain.methods.insert(key);
        }
    }
    // Interfaces of each class, through superclasses, the JAR's superinterfaces and those of the
    // JDK's collection interfaces, so a class that implements `Set` is a `Collection` too.
    let hierarchy = server_hierarchy();
    let closure = |start: Vec<String>| {
        let mut all = BTreeSet::new();
        let mut work = start;
        while let Some(interface) = work.pop() {
            if let Some(class) = by_name.get(&interface) {
                work.extend(class.interfaces.iter().map(ToString::to_string));
            } else if let Some((_, interfaces)) = hierarchy.get(&interface) {
                // A server interface's own superinterfaces, from the server's hierarchy.
                work.extend(interfaces.iter().cloned());
            } else if let Some((_, supers)) = JDK_SUPERINTERFACES
                .iter()
                .find(|(name, _)| *name == interface)
            {
                work.extend(supers.iter().map(|&name| name.to_owned()));
            }
            all.insert(interface);
        }
        all
    };
    for name in &names {
        let mut start = Vec::new();
        let mut current = Some(name.as_str());
        while let Some(class) = current {
            if let Some(class) = by_name.get(class) {
                start.extend(class.interfaces.iter().map(ToString::to_string));
            }
            current = plain.supers.get(class).map(String::as_str);
        }
        let all = closure(start);
        plain.interfaces.extend(all.iter().cloned());
        // Added to what a modelled class already implements (a box is `Comparable`).
        plain.implements.entry(name.clone()).or_default().extend(all);
    }
    plain.interfaces.extend(
        parsed
            .iter()
            .filter(|class| class.access_flags.contains(ClassAccessFlags::INTERFACE))
            .map(|class| class.this_class.to_string()),
    );
    // Default and private methods of the JAR's interfaces. An interface with a `<clinit>` that
    // declares one is initialized with each class that implements it (JLS 12.4.2).
    for class in parsed
        .iter()
        .filter(|class| class.access_flags.contains(ClassAccessFlags::INTERFACE))
    {
        let name = class.this_class.to_string();
        plain.superinterfaces.insert(
            name.clone(),
            class.interfaces.iter().map(ToString::to_string).collect(),
        );
        plain.defaults.insert(name.clone());
        for method in &class.methods {
            if method.name.starts_with('<')
                || method
                    .access_flags
                    .intersects(MethodAccessFlags::STATIC | MethodAccessFlags::ABSTRACT)
            {
                continue;
            }
            let key = (
                name.clone(),
                method.name.to_string(),
                method.descriptor.to_string(),
            );
            if method.access_flags.contains(MethodAccessFlags::PRIVATE) {
                plain.private.insert(key.clone());
            }
            plain.methods.insert(key);
        }
    }
    let sites = lambda_sites(parsed);
    plain
        .interfaces
        .extend(sites.iter().map(|site| site.interface.clone()));
    // `String`: a reserved id and its `char[]`; code builds strings only through literals
    // and concatenation, so the class is not concrete for `new`.
    plain.identify(strings::STRING.to_owned());
    plain.classes.insert(
        strings::STRING.to_owned(),
        Layout {
            size: 16,
            fields: HashMap::new(),
        },
    );
    plain
        .implements
        .entry(strings::STRING.to_owned())
        .or_default()
        .extend(["java/lang/CharSequence".to_owned(), "java/lang/Comparable".to_owned()]);
    plain.concats = strings::concat_sites(parsed);
    plain.records = records::record_sites(parsed);
    // `StringBuilder`: its `char[]` is a reference field, so no static field may hold one.
    plain.identify(strings::STRING_BUILDER.to_owned());
    plain.classes.insert(
        strings::STRING_BUILDER.to_owned(),
        Layout {
            size: strings::BUILDER_BYTES,
            fields: HashMap::from([("value".to_owned(), (Kind::Ref, Narrow::None, OBJECT_HEADER))]),
        },
    );
    plain.concrete.insert(strings::STRING_BUILDER.to_owned());
    plain
        .implements
        .entry(strings::STRING_BUILDER.to_owned())
        .or_default()
        .extend([
            "java/lang/Appendable".to_owned(),
            "java/lang/CharSequence".to_owned(),
        ]);
    plain.interfaces.extend([
        "java/lang/Appendable".to_owned(),
        "java/lang/CharSequence".to_owned(),
    ]);
    // `Pattern`: only `Pattern.compile` makes one, keeping its regex and flags.
    plain.identify(strings::PATTERN.to_owned());
    plain.classes.insert(
        strings::PATTERN.to_owned(),
        Layout {
            size: strings::PATTERN_BYTES,
            fields: HashMap::from([
                ("pattern".to_owned(), (Kind::Ref, Narrow::None, OBJECT_HEADER)),
                ("flags".to_owned(), (Kind::Int, Narrow::None, OBJECT_HEADER + 8)),
            ]),
        },
    );
    // `ArrayList` and its iterator, behind `List`, `Collection`, `Iterable` and `Iterator`.
    // Both hold references, so no static field may keep one.
    for (name, size, concrete, interfaces) in [
        (
            collections::ARRAY_LIST,
            collections::LIST_BYTES,
            true,
            &collections::INTERFACES[..3],
        ),
        (
            collections::ITERATOR,
            collections::ITERATOR_BYTES,
            false,
            &collections::INTERFACES[3..],
        ),
        (
            collections::LIST12,
            collections::LIST_BYTES,
            false,
            &collections::INTERFACES[..3],
        ),
        (
            collections::LIST_N,
            collections::LIST_BYTES,
            false,
            &collections::INTERFACES[..3],
        ),
        (
            collections::ARRAYS_LIST,
            collections::LIST_BYTES,
            false,
            &collections::INTERFACES[..3],
        ),
        (
            collections::EMPTY_LIST,
            collections::LIST_BYTES,
            false,
            &collections::INTERFACES[..3],
        ),
    ] {
        plain.identify(name.to_owned());
        plain.classes.insert(
            name.to_owned(),
            Layout {
                size,
                fields: HashMap::from([(
                    "elements".to_owned(),
                    (Kind::Ref, Narrow::None, OBJECT_HEADER),
                )]),
            },
        );
        if concrete {
            plain.concrete.insert(name.to_owned());
        }
        plain.implements.insert(
            name.to_owned(),
            interfaces
                .iter()
                .map(|interface| (*interface).to_owned())
                .collect(),
        );
    }
    plain.interfaces.extend(
        collections::INTERFACES
            .iter()
            .chain(&maps::INTERFACES)
            .map(|interface| (*interface).to_owned()),
    );
    // `HashMap`, its nodes (`Map.Entry`) and its views; all hold references.
    for (name, size, concrete, interfaces) in [
        (
            maps::HASH_MAP,
            maps::MAP_BYTES,
            true,
            &["java/util/Map"][..],
        ),
        (
            maps::NODE,
            maps::NODE_BYTES,
            false,
            &["java/util/Map$Entry"][..],
        ),
        (
            maps::SET_VIEW,
            maps::VIEW_BYTES,
            false,
            &[
                "java/util/Set",
                "java/util/Collection",
                "java/lang/Iterable",
            ][..],
        ),
        (
            maps::VALUES_VIEW,
            maps::VIEW_BYTES,
            false,
            &["java/util/Collection", "java/lang/Iterable"][..],
        ),
        (
            maps::HASH_SET,
            maps::MAP_BYTES,
            true,
            &[
                "java/util/Set",
                "java/util/Collection",
                "java/lang/Iterable",
            ][..],
        ),
        (
            maps::LINKED_HASH_MAP,
            maps::MAP_BYTES,
            true,
            &["java/util/Map"][..],
        ),
        (
            maps::LINKED_HASH_SET,
            maps::MAP_BYTES,
            true,
            &[
                "java/util/Set",
                "java/util/Collection",
                "java/lang/Iterable",
            ][..],
        ),
        (
            maps::TREE_MAP,
            maps::MAP_BYTES,
            true,
            &[
                "java/util/Map",
                "java/util/SortedMap",
                "java/util/NavigableMap",
            ][..],
        ),
    ] {
        plain.identify(name.to_owned());
        plain.classes.insert(
            name.to_owned(),
            Layout {
                size,
                fields: HashMap::from([(
                    "contents".to_owned(),
                    (Kind::Ref, Narrow::None, OBJECT_HEADER),
                )]),
            },
        );
        if concrete {
            plain.concrete.insert(name.to_owned());
        }
        plain.implements.insert(
            name.to_owned(),
            interfaces
                .iter()
                .map(|interface| (*interface).to_owned())
                .collect(),
        );
    }
    // In the JDK both extend their hashed parent: `instanceof HashMap` holds.
    plain
        .supers
        .insert(maps::LINKED_HASH_MAP.to_owned(), maps::HASH_MAP.to_owned());
    plain
        .supers
        .insert(maps::LINKED_HASH_SET.to_owned(), maps::HASH_SET.to_owned());
    // The boxes: immutable, built only by `valueOf`. `Number` is their abstract superclass.
    plain.identify("java/lang/Number".to_owned());
    plain.classes.insert(
        "java/lang/Number".to_owned(),
        Layout {
            size: OBJECT_HEADER,
            fields: HashMap::new(),
        },
    );
    for kind in boxes::BOXES {
        let name = kind.class().to_owned();
        plain.identify(name.clone());
        plain.classes.insert(
            name.clone(),
            Layout {
                size: boxes::BOX_BYTES,
                fields: HashMap::from([(
                    "value".to_owned(),
                    (kind.kind(), Narrow::None, OBJECT_HEADER),
                )]),
            },
        );
        // Each box is `Comparable`, as `Comparator.naturalOrder()` casts it.
        plain
            .implements
            .entry(name.clone())
            .or_default()
            .insert("java/lang/Comparable".to_owned());
        if !matches!(kind, boxes::BoxType::Boolean | boxes::BoxType::Character) {
            plain.supers.insert(name, "java/lang/Number".to_owned());
        }
    }
    // The primitive types' `Class` objects (`Integer.TYPE`), named as Java names them.
    for (_, name) in PRIMITIVE_CLASSES {
        plain.identify(name.to_owned());
    }
    if !plain.ids.contains_key("java/lang/Void") {
        plain.identify("java/lang/Void".to_owned());
    }
    // `java.lang.Class`: the module's class objects, which nothing creates at run time.
    plain.identify(objects::CLASS.to_owned());
    plain.classes.insert(
        objects::CLASS.to_owned(),
        Layout {
            size: objects::CLASS_BYTES,
            fields: HashMap::new(),
        },
    );
    // The JDK types a class literal names for Gson: a `Class` object each, no objects.
    for name in objects::JDK_CLASS_OBJECTS {
        if !plain.ids.contains_key(name) {
            plain.identify(name.to_owned());
        }
    }
    // A `Class` is a `java.lang.reflect.Type`, as Gson's `registerTypeAdapter(Foo.class, …)`
    // casts it.
    plain.implements.insert(
        objects::CLASS.to_owned(),
        BTreeSet::from(["java/lang/reflect/Type".to_owned()]),
    );
    // `java.util.Locale`: a few constants in module data, with no reference fields.
    plain.identify(library::LOCALE.to_owned());
    plain.classes.insert(
        library::LOCALE.to_owned(),
        Layout {
            size: library::LOCALE_BYTES,
            fields: HashMap::new(),
        },
    );
    // `java.util.Random`: primitive fields only, so a static field may keep one.
    plain.identify(library::RANDOM.to_owned());
    plain.classes.insert(
        library::RANDOM.to_owned(),
        Layout {
            size: library::RANDOM_BYTES,
            fields: HashMap::new(),
        },
    );
    plain.concrete.insert(library::RANDOM.to_owned());
    plain.implements.insert(
        library::RANDOM.to_owned(),
        BTreeSet::from(["java/util/random/RandomGenerator".to_owned()]),
    );
    // Layouts, superclasses first: inherited fields keep their offsets after the header.
    let mut done: BTreeSet<String> = BTreeSet::new();
    done.insert(library::RANDOM.to_owned());
    // The JDK exceptions: `detailMessage` and `cause` before a subclass's own fields.
    for &(name, parent) in exceptions::THROWABLES {
        plain.identify(name.to_owned());
        plain.classes.insert(
            name.to_owned(),
            Layout {
                size: exceptions::THROWABLE_BYTES,
                fields: HashMap::new(),
            },
        );
        plain.concrete.insert(name.to_owned());
        if let Some(parent) = parent {
            plain.supers.insert(name.to_owned(), parent.to_owned());
        }
        done.insert(name.to_owned());
    }
    while names.iter().any(|name| !done.contains(name)) {
        for name in &names {
            if done.contains(name)
                || plain
                    .supers
                    .get(name)
                    .is_some_and(|parent| !done.contains(parent))
            {
                continue;
            }
            let (mut fields, mut offset) = plain.supers.get(name).map_or_else(
                || (HashMap::new(), OBJECT_HEADER),
                |parent| {
                    let layout = &plain.classes[parent];
                    (layout.fields.clone(), layout.size)
                },
            );
            for field in &by_name[name].fields {
                if field.access_flags.contains(FieldAccessFlags::STATIC) {
                    continue;
                }
                let narrow = match (field.descriptor.dimensions, &field.descriptor.field_type) {
                    (0, FieldType::Boolean) => Narrow::Boolean,
                    (0, FieldType::Byte) => Narrow::Byte,
                    (0, FieldType::Char) => Narrow::Char,
                    (0, FieldType::Short) => Narrow::Short,
                    _ => Narrow::None,
                };
                let kind = opaque_kind(&field.descriptor, &plain).expect("campo de clase simple");
                fields.insert(field.name.to_string(), (kind, narrow, offset));
                offset += 8;
            }
            let layout = plain.classes.get_mut(name).expect("clase");
            layout.size = offset;
            layout.fields = fields;
            done.insert(name.clone());
        }
    }
    // Hosted classes before the lambdas, which may bind their methods.
    plain.hosted = host::hosted_classes(parsed, host_classes, server_mixins, neoforge);
    plain.jar_interfaces = parsed
        .iter()
        .filter(|class| class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .collect();
    plain.unmade = parsed
        .iter()
        .filter(|class| !class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .filter(|name| {
            !plain.classes.contains_key(name)
                && !plain.hosted.contains(name)
                && !host_classes.contains(name)
        })
        .collect();
    plain.hosted_implements = parsed
        .iter()
        .filter(|class| plain.hosted.contains(&*class.this_class))
        .map(|class| {
            let mut start = Vec::new();
            let mut current = Some(class);
            while let Some(class) = current {
                start.extend(class.interfaces.iter().map(ToString::to_string));
                current = class
                    .super_class
                    .as_deref()
                    .and_then(|parent| by_name.get(parent).copied());
            }
            (class.this_class.to_string(), closure(start))
        })
        .collect();
    plain.constructible = host::constructible(parsed, &plain.hosted, neoforge);
    plain.hosted_supers = parsed
        .iter()
        .filter(|class| plain.hosted.contains(&*class.this_class))
        .filter_map(|class| {
            Some((
                class.this_class.to_string(),
                class.super_class.as_deref()?.to_owned(),
            ))
        })
        .collect();
    plain.hosted_statics = parsed
        .iter()
        .filter(|class| plain.hosted.contains(&*class.this_class))
        .flat_map(|class| {
            let statics = class.methods.iter().filter(|method| method.access_flags.contains(MethodAccessFlags::STATIC));
            statics.map(|method| (class.this_class.to_string(), method.name.to_string(), method.descriptor.to_string()))
        })
        .collect();
    plain.hosted_methods = parsed
        .iter()
        .filter(|class| plain.hosted.contains(&*class.this_class))
        .flat_map(|class| {
            class
                .methods
                .iter()
                .filter(|method| {
                    // The constructors of one that is not constructible run compiled on the
                    // object the server makes (`mixins::hosted_constructors`).
                    (!method.name.starts_with('<')
                        || (method.name == "<init>" && !plain.constructible.contains(&*class.this_class)))
                        && !method
                            .access_flags
                            .intersects(MethodAccessFlags::STATIC | MethodAccessFlags::ABSTRACT)
                })
                .map(|method| {
                    (
                        class.this_class.to_string(),
                        method.name.to_string(),
                        method.descriptor.to_string(),
                    )
                })
        })
        .collect();
    let declared: BTreeSet<Key> = parsed
        .iter()
        .filter(|class| plain.hosted.contains(&*class.this_class))
        .flat_map(|class| {
            let instance = class.methods.iter().filter(|method| {
                !method.name.starts_with('<')
                    && !method.access_flags.intersects(MethodAccessFlags::STATIC | MethodAccessFlags::PRIVATE)
            });
            instance.map(|method| (class.this_class.to_string(), method.name.to_string(), method.descriptor.to_string()))
        })
        .collect();
    plain.redefined = declared
        .iter()
        .flat_map(|(class, name, descriptor)| {
            let above = std::iter::successors(plain.hosted_supers.get(class), |parent| plain.hosted_supers.get(*parent));
            above
                .map(|parent| (parent.clone(), name.clone(), descriptor.clone()))
                .filter(|over| declared.contains(over))
                .flat_map(|over| [over, (class.clone(), name.clone(), descriptor.clone())])
                .collect::<Vec<_>>()
        })
        // What the mod calls through its own interface, by the class's own body or the default.
        .chain(parsed.iter().filter(|class| plain.jar_interfaces.contains(&*class.this_class)).flat_map(|interface| {
            let instance = interface.methods.iter().filter(|method| !method.access_flags.contains(MethodAccessFlags::STATIC));
            instance.flat_map(|method| {
                let of = |class: &str| (class.to_owned(), method.name.to_string(), method.descriptor.to_string());
                let implementors = plain.hosted_implements.iter().filter(|(_, all)| all.contains(&*interface.this_class));
                let mut own: Vec<Key> = implementors.map(|(class, _)| of(class)).filter(|own| declared.contains(own)).collect();
                if !own.is_empty() && !method.access_flags.contains(MethodAccessFlags::ABSTRACT) {
                    own.push(of(&interface.this_class));
                }
                own
            })
        }))
        .collect();
    // The server's classes a mod names by literal (`CompoundTag.class`): `Class` objects of the
    // module, named as Java names them, which a map may key by. Against Minecraft only.
    // Also the JAR's interfaces, as Gson's `registerTypeAdapter(CaptureCalculator.class, …)`,
    // and the JAR's classes only a literal names, which the JVM does not load for it.
    let jar_interfaces: BTreeSet<String> = parsed
        .iter()
        .filter(|class| class.access_flags.contains(ClassAccessFlags::INTERFACE))
        .map(|class| class.this_class.to_string())
        .collect();
    let loaded: BTreeSet<String> = parsed.iter().map(|class| class.this_class.to_string()).collect();
    let literal_only = |name: &str| !loaded.contains(name) && !name.starts_with("java/") && !name.starts_with("javax/") && !name.starts_with("net/minecraft/");
    let against_mc = host::against_minecraft(host_classes);
    for class in parsed {
        for method in &class.methods {
            let Ok(body) = unique_code_body(method) else {
                continue;
            };
            let Some(code) = body.bytecode.as_ref() else {
                continue;
            };
            for (_, opcode) in &code.opcodes {
                if let Opcode::Ldc(Loadable::ClassInfo(name)) | Opcode::LdcW(Loadable::ClassInfo(name)) = opcode
                    && !name.starts_with('[')
                    && (jar_interfaces.contains(name.as_ref())
                        || (against_mc && (host_classes.contains(name.as_ref()) || literal_only(name.as_ref()))))
                    && !plain.ids.contains_key(name.as_ref())
                {
                    plain.identify(name.to_string());
                }
            }
        }
    }
    plain.index_instances();
    // Lambdas once every class is known: their types may name the JDK's boxes and collections.
    for site in sites {
        let Some(lambda) = site.lambda(&plain) else {
            continue;
        };
        let id = plain.ids.len() as i64 + 1;
        let mut fields = HashMap::new();
        for (index, &kind) in lambda.captured.iter().enumerate() {
            fields.insert(
                format!("captured{index}"),
                (kind, Narrow::None, OBJECT_HEADER + 8 * index as i32),
            );
        }
        plain.classes.insert(
            lambda.class.clone(),
            Layout {
                size: OBJECT_HEADER + 8 * lambda.captured.len() as i32,
                fields,
            },
        );
        plain.ids.insert(lambda.class.clone(), id);
        plain.concrete.insert(lambda.class.clone());
        plain
            .implements
            .insert(lambda.class.clone(), closure(vec![site.interface.clone()]));
        plain.methods.insert(lambda.method.clone());
        plain.lambdas.insert(site.at, lambda);
    }
    // The server's wrappers: a reference field keeps them out of static fields.
    plain.identify(host::FOREIGN.to_owned());
    plain.classes.insert(
        host::FOREIGN.to_owned(),
        Layout {
            size: host::FOREIGN_BYTES,
            fields: HashMap::from([(
                "handle".to_owned(),
                (Kind::Ref, Narrow::None, OBJECT_HEADER),
            )]),
        },
    );
    plain.server_mixins.clone_from(server_mixins);
    if against_mc {
        plain.shared = plain.classes.keys().filter(|name| host::shared_name(name)).cloned().collect();
        // A handler's callback is the server's on its own classes, the module's on these.
        if !server_mixins.is_empty() {
            let callbacks = [mixins::CALLBACK, mixins::RETURNABLE].map(str::to_owned);
            plain.shared.extend(callbacks.into_iter().filter(|name| plain.classes.contains_key(name)));
        }
    }
    host::host_interfaces(parsed, &mut plain, host_classes);
    plain.index_instances();
    plain
}

/// Each compiled method's function, parameters and result.
type CompiledIds = HashMap<Key, (FuncId, Vec<Kind>, Kind)>;

/// Nested calls of recursive methods before one reports `UNSUPPORTED`, as `toString` does.
const MAX_DEPTH: i64 = 512;

/// A JAR class as class initialization sees it.
struct ClassInfo {
    super_class: Option<String>,
    has_clinit: bool,
    /// Its direct superinterfaces, in its `implements` (or `extends`) order.
    interfaces: Vec<String>,
    /// An interface that declares a default method, which a class's initialization initializes.
    declares_defaults: bool,
    interface: bool,
}

/// JLS 12.4.2, step 7: the superinterfaces of a class that declare a default method, which
/// its initialization initializes after its superclass. Each direct interface's superinterfaces
/// come before it, left to right; an interface initializes none.
fn default_superinterfaces(class: &str, classes: &BTreeMap<String, ClassInfo>) -> Vec<String> {
    fn visit(interface: &str, classes: &BTreeMap<String, ClassInfo>, out: &mut Vec<String>) {
        let Some(info) = classes.get(interface) else {
            return;
        };
        for parent in &info.interfaces {
            visit(parent, classes, out);
        }
        if info.declares_defaults && !out.iter().any(|known| known == interface) {
            out.push(interface.to_owned());
        }
    }
    let mut out = Vec::new();
    if let Some(info) = classes.get(class).filter(|info| !info.interface) {
        for interface in &info.interfaces {
            visit(interface, classes, &mut out);
        }
    }
    out
}

/// Static fields the frontend stores in module data: primitives, primitive arrays and plain
/// objects with only primitive fields. Only `<clinit>` stores references, so the permanent data
/// never reaches an object of a call's arena.
#[derive(Default)]
struct Statics {
    fields: HashMap<(String, String), (Kind, Narrow)>,
    /// The declaring class of a field named through a class of the JAR, as Java resolves it.
    owners: HashMap<(String, String), String>,
    /// The static reference fields of the JAR's classes whose type the frontend does not
    /// model, by declaring class and name.
    opaque: HashSet<(String, String)>,
}

impl Statics {
    /// A static reference field of a type the frontend does not model, as the opcode names it.
    fn opaque_field(&self, member: &MemberRef<'_>) -> Option<(String, String)> {
        let field = (
            member.class_name.to_string(),
            member.name_and_type.name.to_string(),
        );
        self.opaque.contains(&field).then_some(field)
    }

    fn resolve(&self, member: &MemberRef<'_>) -> Option<(String, String)> {
        let name = member.name_and_type.name.to_string();
        let owner = self
            .owners
            .get(&(member.class_name.to_string(), name.clone()))?;
        Some((owner.clone(), name))
    }
}

fn static_fields(parsed: &[ClassFile<'_>], plain: &Plain) -> Statics {
    use cafebabe::FieldAccessFlags;
    let mut statics = Statics::default();
    for class in parsed {
        for field in &class.fields {
            if !field.access_flags.contains(FieldAccessFlags::STATIC) {
                continue;
            }
            let descriptor = &field.descriptor;
            // Every reference store passes the write barrier: `putfield`, `aastore` and the
            // changes of the modelled collections, maps, iterators and builders. So a static
            // field may keep any object the frontend compiles.
            let safe = |name: &str| plain.is_reference(name);
            let allowed = match (descriptor.dimensions, &descriptor.field_type) {
                (_, FieldType::Object(name)) => safe(name.as_ref()),
                _ => true,
            };
            if !allowed {
                statics
                    .opaque
                    .insert((class.this_class.to_string(), field.name.to_string()));
                continue;
            }
            let narrow = match (descriptor.dimensions, &descriptor.field_type) {
                (0, FieldType::Boolean) => Narrow::Boolean,
                (0, FieldType::Byte) => Narrow::Byte,
                (0, FieldType::Char) => Narrow::Char,
                (0, FieldType::Short) => Narrow::Short,
                _ => Narrow::None,
            };
            if let Some(kind) = kind_of(descriptor, plain) {
                statics.fields.insert(
                    (class.this_class.to_string(), field.name.to_string()),
                    (kind, narrow),
                );
            }
        }
    }
    let mut declared: HashMap<&str, Vec<&str>> = HashMap::new();
    for (owner, name) in statics.fields.keys() {
        declared.entry(owner).or_default().push(name);
    }
    let by_name: HashMap<&str, &ClassFile<'_>> = parsed.iter().map(|class| (&*class.this_class, class)).collect();
    // A field is looked up in the class, its superinterfaces and then its superclass (JVMS
    // 5.4.3.2): Kotlin names the subclass for a constant of an interface.
    for class in parsed {
        let mut pending = vec![&*class.this_class];
        while let Some(ancestor) = pending.pop() {
            for name in declared.get(ancestor).into_iter().flatten() {
                statics
                    .owners
                    .entry((class.this_class.to_string(), (*name).to_owned()))
                    .or_insert_with(|| ancestor.to_owned());
            }
            if let Some(ancestor) = by_name.get(ancestor) {
                pending.extend(ancestor.super_class.as_deref());
                pending.extend(ancestor.interfaces.iter().rev().map(|interface| &**interface));
            }
        }
    }
    statics
}

/// Minecraft's type hierarchy of the instance's version, when the launcher gives one
/// (`PUMPKIN_HYBRID_HIERARCHY`, see `remap::hierarchy_tsv`): each server class's superclass
/// and interfaces, so a mod's class that implements a server interface is also each of its
/// superinterfaces (`ResourceManagerReloadListener` is a `PreparableReloadListener`).
/// Empty without one: a server interface's superinterfaces are then unknown.
fn server_hierarchy() -> &'static HashMap<String, (String, Vec<String>)> {
    static TABLE: std::sync::OnceLock<HashMap<String, (String, Vec<String>)>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let Some(path) = std::env::var_os("PUMPKIN_HYBRID_HIERARCHY") else {
            return HashMap::new();
        };
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let name = fields.next()?.to_owned();
                let parent = fields.next().unwrap_or_default().to_owned();
                Some((name, (parent, fields.map(str::to_owned).collect())))
            })
            .collect()
    })
}

/// The JDK interfaces the server's classes name as theirs (`Iterable` of a registry), and an
/// enum's `Comparable`: a server object may pass such a test, which the server answers.
pub(super) fn server_jdk_interfaces() -> &'static BTreeSet<String> {
    static SET: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        let mut set = BTreeSet::new();
        for (parent, interfaces) in server_hierarchy().values() {
            if parent == "java/lang/Enum" {
                set.insert("java/lang/Comparable".to_owned());
            }
            // An NBT list, which 1.21.1 makes an `AbstractList`.
            if parent == "java/util/AbstractList" {
                set.insert("java/util/Collection".to_owned());
            }
            set.extend(interfaces.iter().filter(|name| name.starts_with("java/")).cloned());
        }
        set
    })
}

/// Classes Java can initialize here: no `<clinit>` or a compiled one, and a superclass that is
/// `Object`, such a class of the JAR or a server class, which the server has initialized.
fn initializable(
    classes: &BTreeMap<String, ClassInfo>,
    host: &BTreeSet<String>,
    compiled: &impl Fn(&Key) -> bool,
) -> BTreeSet<String> {
    let mut ready = BTreeSet::new();
    loop {
        let before = ready.len();
        for (name, info) in classes {
            let own = !info.has_clinit
                || compiled(&(name.clone(), "<clinit>".to_owned(), "()V".to_owned()));
            let parent = match info.super_class.as_deref() {
                None | Some("java/lang/Object") => true,
                // The JDK's exceptions and `Random` initialize nothing a program can observe.
                Some(parent) => {
                    ready.contains(parent)
                        || (!classes.contains_key(parent)
                            && (exceptions::is_throwable(parent)
                                || parent == library::RANDOM
                                || host.contains(parent)))
                }
            };
            let interfaces = default_superinterfaces(name, classes)
                .iter()
                .all(|interface| ready.contains(interface));
            if own && parent && interfaces {
                ready.insert(name.clone());
            }
        }
        if ready.len() == before {
            return ready;
        }
    }
}

/// What the stack typing reads besides the method itself.
struct Context<'s> {
    signatures: HashMap<Key, (Vec<Kind>, Kind)>,
    /// Every class of the JAR and its libraries.
    classes: &'s BTreeMap<String, ClassInfo>,
    /// Classes whose statics and static methods are reachable: see `initializable`.
    callable: &'s BTreeSet<String>,
    plain: &'s Plain,
    statics: &'s Statics,
}

const FUNCTION_APPLY: (&str, &str, &str) = (
    "java/util/function/Function",
    "apply",
    "(Ljava/lang/Object;)Ljava/lang/Object;",
);
const BI_FUNCTION_APPLY: (&str, &str, &str) = (
    "java/util/function/BiFunction",
    "apply",
    "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;",
);

const COMPARATOR_COMPARE: (&str, &str, &str) = (
    "java/util/Comparator",
    "compare",
    "(Ljava/lang/Object;Ljava/lang/Object;)I",
);
const COMPARABLE_COMPARE_TO: (&str, &str, &str) =
    ("java/lang/Comparable", "compareTo", "(Ljava/lang/Object;)I");

/// The compiled `compare` and `compareTo` methods a `TreeMap` can reach.
fn comparison_targets(plain: &Plain) -> Vec<Key> {
    [COMPARATOR_COMPARE, COMPARABLE_COMPARE_TO]
        .into_iter()
        .flat_map(|(interface, name, descriptor)| {
            plain
                .receivers(interface)
                .filter_map(move |class| plain.resolve(class, name, descriptor))
        })
        .collect()
}

/// The compiled `apply` methods a map's `compute*` and `merge` can reach.
fn function_targets(plain: &Plain) -> Vec<Key> {
    [FUNCTION_APPLY, BI_FUNCTION_APPLY]
        .into_iter()
        .flat_map(|(interface, name, descriptor)| {
            plain
                .receivers(interface)
                .filter_map(move |class| plain.resolve(class, name, descriptor))
        })
        .collect()
}

/// How an instance call names its method, for the library intrinsics.
const fn via(opcode: &Opcode<'_>) -> collections::Via {
    match opcode {
        Opcode::Invokespecial(_) => collections::Via::Special,
        Opcode::Invokeinterface(..) => collections::Via::Interface,
        _ => collections::Via::Virtual,
    }
}

fn member_key(member: &MemberRef<'_>) -> Key {
    (
        member.class_name.to_string(),
        member.name_and_type.name.to_string(),
        member.name_and_type.descriptor.to_string(),
    )
}

fn field_of<'p>(plain: &'p Plain, member: &MemberRef<'_>) -> Option<&'p (Kind, Narrow, i32)> {
    plain
        .classes
        .get(member.class_name.as_ref())?
        .fields
        .get(member.name_and_type.name.as_ref())
}

fn is_object_init(member: &MemberRef<'_>) -> bool {
    member.class_name == "java/lang/Object"
        && member.name_and_type.name == "<init>"
        && member.name_and_type.descriptor == "()V"
}

/// Stack effect of one instruction on the abstract stack, or why it is outside the frontend.
fn step(
    opcode: &Opcode<'_>,
    stack: &mut Vec<Kind>,
    class: &str,
    context: &Context<'_>,
    result: Kind,
) -> std::result::Result<(), String> {
    use Kind::{Double, Float, Int, Long, Ref};
    let signatures = &context.signatures;
    let callable = context.callable;
    let pop = |stack: &mut Vec<Kind>, kind: Kind| match stack.pop() {
        Some(found) if found == kind => Ok(()),
        _ => Err("pila inválida".to_owned()),
    };
    let binary = |stack: &mut Vec<Kind>, kind: Kind| -> std::result::Result<(), String> {
        for _ in 0..2 {
            match stack.pop() {
                Some(found) if found == kind => {}
                _ => return Err("pila inválida".to_owned()),
            }
        }
        stack.push(kind);
        Ok(())
    };
    match opcode {
        Opcode::IconstM1
        | Opcode::Iconst0
        | Opcode::Iconst1
        | Opcode::Iconst2
        | Opcode::Iconst3
        | Opcode::Iconst4
        | Opcode::Iconst5
        | Opcode::Bipush(_)
        | Opcode::Sipush(_) => stack.push(Int),
        Opcode::Lconst0 | Opcode::Lconst1 => stack.push(Long),
        Opcode::Fconst0 | Opcode::Fconst1 | Opcode::Fconst2 => stack.push(Float),
        Opcode::Dconst0 | Opcode::Dconst1 => stack.push(Double),
        Opcode::Ldc(Loadable::ClassInfo(name)) | Opcode::LdcW(Loadable::ClassInfo(name))
            if objects::class_literal(name, context.plain) =>
        {
            stack.push(Ref);
        }
        // With `PUMPKIN_AOT_TRACE`, why a class literal has no `Class` here.
        Opcode::Ldc(Loadable::ClassInfo(name)) | Opcode::LdcW(Loadable::ClassInfo(name))
            if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() && {
                eprintln!(
                    "LITERAL {name}: id {}, clase {}, interfaz {}, alojada {}, del servidor {}",
                    context.plain.ids.contains_key(name.as_ref()),
                    context.plain.classes.contains_key(name.as_ref()),
                    context.plain.interfaces.contains(name.as_ref()),
                    context.plain.hosted.contains(name.as_ref()),
                    context.plain.host_classes.contains(name.as_ref()),
                );
                false
            } =>
        {
            unreachable!("la guarda solo traza")
        }
        Opcode::Ldc(Loadable::LiteralConstant(literal))
        | Opcode::LdcW(Loadable::LiteralConstant(literal))
        | Opcode::Ldc2W(Loadable::LiteralConstant(literal)) => stack.push(match literal {
            LiteralConstant::Integer(_) => Int,
            LiteralConstant::Float(_) => Float,
            LiteralConstant::Long(_) => Long,
            LiteralConstant::Double(_) => Double,
            LiteralConstant::String(_) => Ref,
            _ => return Err("constante no primitiva".to_owned()),
        }),
        // Constants the module cannot make: a class it does not model, a method handle or
        // type, or a dynamic constant. They report `UNSUPPORTED`.
        Opcode::Ldc(loadable) | Opcode::LdcW(loadable) | Opcode::Ldc2W(loadable) => {
            stack.push(unmade_constant(loadable).ok_or_else(|| opcode_name(opcode))?);
        }
        Opcode::Iload(_) => stack.push(Int),
        Opcode::Lload(_) => stack.push(Long),
        Opcode::Fload(_) => stack.push(Float),
        Opcode::Dload(_) => stack.push(Double),
        Opcode::Istore(_) => pop(stack, Int)?,
        Opcode::Lstore(_) => pop(stack, Long)?,
        Opcode::Fstore(_) => pop(stack, Float)?,
        Opcode::Dstore(_) => pop(stack, Double)?,
        Opcode::Iinc(..) => {}
        Opcode::Iadd
        | Opcode::Isub
        | Opcode::Imul
        | Opcode::Idiv
        | Opcode::Irem
        | Opcode::Ishl
        | Opcode::Ishr
        | Opcode::Iushr
        | Opcode::Iand
        | Opcode::Ior
        | Opcode::Ixor => binary(stack, Int)?,
        Opcode::Ladd
        | Opcode::Lsub
        | Opcode::Lmul
        | Opcode::Ldiv
        | Opcode::Lrem
        | Opcode::Land
        | Opcode::Lor
        | Opcode::Lxor => binary(stack, Long)?,
        Opcode::Lshl | Opcode::Lshr | Opcode::Lushr => {
            pop(stack, Int)?;
            pop(stack, Long)?;
            stack.push(Long);
        }
        Opcode::Fadd | Opcode::Fsub | Opcode::Fmul | Opcode::Fdiv | Opcode::Frem => {
            binary(stack, Float)?;
        }
        Opcode::Dadd | Opcode::Dsub | Opcode::Dmul | Opcode::Ddiv | Opcode::Drem => {
            binary(stack, Double)?;
        }
        Opcode::Ineg => {
            pop(stack, Int)?;
            stack.push(Int);
        }
        Opcode::Lneg => {
            pop(stack, Long)?;
            stack.push(Long);
        }
        Opcode::Fneg => {
            pop(stack, Float)?;
            stack.push(Float);
        }
        Opcode::Dneg => {
            pop(stack, Double)?;
            stack.push(Double);
        }
        Opcode::I2l | Opcode::I2f | Opcode::I2d | Opcode::I2b | Opcode::I2c | Opcode::I2s => {
            pop(stack, Int)?;
            stack.push(match opcode {
                Opcode::I2l => Long,
                Opcode::I2f => Float,
                Opcode::I2d => Double,
                _ => Int,
            });
        }
        Opcode::L2i | Opcode::L2f | Opcode::L2d => {
            pop(stack, Long)?;
            stack.push(match opcode {
                Opcode::L2i => Int,
                Opcode::L2f => Float,
                _ => Double,
            });
        }
        Opcode::F2i | Opcode::F2l | Opcode::F2d => {
            pop(stack, Float)?;
            stack.push(match opcode {
                Opcode::F2i => Int,
                Opcode::F2l => Long,
                _ => Double,
            });
        }
        Opcode::D2i | Opcode::D2l | Opcode::D2f => {
            pop(stack, Double)?;
            stack.push(match opcode {
                Opcode::D2i => Int,
                Opcode::D2l => Long,
                _ => Float,
            });
        }
        Opcode::Lcmp => {
            pop(stack, Long)?;
            pop(stack, Long)?;
            stack.push(Int);
        }
        Opcode::Fcmpl | Opcode::Fcmpg => {
            pop(stack, Float)?;
            pop(stack, Float)?;
            stack.push(Int);
        }
        Opcode::Dcmpl | Opcode::Dcmpg => {
            pop(stack, Double)?;
            pop(stack, Double)?;
            stack.push(Int);
        }
        Opcode::Ifeq(_)
        | Opcode::Ifne(_)
        | Opcode::Iflt(_)
        | Opcode::Ifge(_)
        | Opcode::Ifgt(_)
        | Opcode::Ifle(_) => pop(stack, Int)?,
        Opcode::IfIcmpeq(_)
        | Opcode::IfIcmpne(_)
        | Opcode::IfIcmplt(_)
        | Opcode::IfIcmpge(_)
        | Opcode::IfIcmpgt(_)
        | Opcode::IfIcmple(_) => {
            pop(stack, Int)?;
            pop(stack, Int)?;
        }
        Opcode::Goto(_) | Opcode::Nop => {}
        Opcode::Tableswitch(_) | Opcode::Lookupswitch(_) => pop(stack, Int)?,
        Opcode::Pop => match stack.pop() {
            Some(kind) if !kind.wide() => {}
            _ => return Err("pila inválida".to_owned()),
        },
        // The lowering tells a wide value by its 64 bits, which references share: forms whose
        // shape depends on a reference's category are left out. The shape of `pop2`, `dup2`
        // and `dup2_x1` depends on the top value only, so a reference below it is fine.
        Opcode::Pop2 => match stack.pop() {
            Some(kind) if kind.wide() => {}
            Some(kind) if kind != Ref => match stack.pop() {
                Some(kind) if !kind.wide() => {}
                _ => return Err("pila inválida".to_owned()),
            },
            _ => return Err("pila inválida".to_owned()),
        },
        Opcode::DupX1 => {
            let len = stack.len();
            if len < 2 || stack[len - 1].wide() || stack[len - 2].wide() {
                return Err("pila inválida".to_owned());
            }
            stack.insert(len - 2, stack[len - 1]);
        }
        Opcode::DupX2 => {
            let len = stack.len();
            if len < 2 || stack[len - 1].wide() || stack[len - 2] == Ref {
                return Err("pila inválida".to_owned());
            }
            if stack[len - 2].wide() {
                stack.insert(len - 2, stack[len - 1]);
            } else if len >= 3 && !stack[len - 3].wide() {
                stack.insert(len - 3, stack[len - 1]);
            } else {
                return Err("pila inválida".to_owned());
            }
        }
        Opcode::Dup2X1 => {
            let len = stack.len();
            let top = stack.last().copied().ok_or("pila inválida")?;
            if top.wide() && len >= 2 && !stack[len - 2].wide() {
                stack.insert(len - 2, top);
            } else if top != Ref
                && !top.wide()
                && len >= 3
                && !stack[len - 2].wide()
                && !stack[len - 3].wide()
            {
                let pair = [stack[len - 2], top];
                stack.splice(len - 3..len - 3, pair);
            } else {
                return Err("pila inválida".to_owned());
            }
        }
        Opcode::Dup => match stack.last() {
            Some(&kind) if !kind.wide() => stack.push(kind),
            _ => return Err("pila inválida".to_owned()),
        },
        Opcode::Dup2 => match stack.last() {
            Some(&kind) if kind.wide() => stack.push(kind),
            Some(&kind) if kind != Ref => {
                let len = stack.len();
                if len < 2 || stack[len - 2].wide() {
                    return Err("pila inválida".to_owned());
                }
                stack.extend_from_within(len - 2..);
            }
            _ => return Err("pila inválida".to_owned()),
        },
        Opcode::Swap => {
            let len = stack.len();
            if len < 2 || stack[len - 1].wide() || stack[len - 2].wide() {
                return Err("pila inválida".to_owned());
            }
            stack.swap(len - 1, len - 2);
        }
        Opcode::Ireturn | Opcode::Lreturn | Opcode::Freturn | Opcode::Dreturn => {
            let kind = match opcode {
                Opcode::Ireturn => Int,
                Opcode::Lreturn => Long,
                Opcode::Freturn => Float,
                _ => Double,
            };
            if kind != result {
                return Err("retorno de otro tipo".to_owned());
            }
            pop(stack, kind)?;
        }
        Opcode::Invokestatic(member) => {
            let (parameters, returned) = if let Some(call) = math_call(member) {
                let (parameters, returned) = math_signature(call);
                (parameters.to_vec(), returned)
            } else if let Some(call) = library::library_call(member) {
                let (parameters, returned) = call.signature();
                (parameters.to_vec(), returned)
            } else if let Some(call) = boxes::box_call(member, false) {
                let (parameters, returned) = call.signature();
                (parameters.to_vec(), returned)
            } else if let Some(piece) = strings::static_call(member) {
                (piece.kind().into_iter().collect(), Ref)
            } else if let Some(call) = objects::objects_call(member) {
                let (parameters, returned) = call.signature();
                (parameters.to_vec(), returned)
            } else if let Some(call) = collections::list_factory(member) {
                call.signature()
            } else if member.class_name == class || callable.contains(member.class_name.as_ref()) {
                // Another class once its `<clinit>` chain compiled; the call runs it first.
                signatures
                    .get(&(
                        member.class_name.to_string(),
                        member.name_and_type.name.to_string(),
                        member.name_and_type.descriptor.to_string(),
                    ))
                    .cloned()
                    // A callee that did not compile reports `UNSUPPORTED` when the call comes.
                    .or_else(|| method_kinds(&member.name_and_type.descriptor))
                    .ok_or_else(|| "llamada a un método no compilado".to_owned())?
            } else if context.classes.contains_key(member.class_name.as_ref()) {
                // A class whose `<clinit>` did not compile: the call reports `UNSUPPORTED`.
                method_kinds(&member.name_and_type.descriptor)
                    .ok_or_else(|| "llamada a un método no compilado".to_owned())?
            } else {
                // A class outside the JAR: the call reports `UNSUPPORTED`.
                method_kinds(&member.name_and_type.descriptor).ok_or_else(|| {
                    "llamada a una clase con inicializador o de fuera del JAR".to_owned()
                })?
            };
            for &kind in parameters.iter().rev() {
                pop(stack, kind)?;
            }
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::Invokespecial(member) if is_object_init(member) => pop(stack, Ref)?,
        opcode
            if host::host_key(opcode, context.plain)
                .is_some_and(|(key, _)| context.plain.host_slots.contains_key(&key)) =>
        {
            let (key, op) = host::host_key(opcode, context.plain).expect("clave del servidor");
            let (arguments, returned) =
                host::wires(&key.2, context.plain.wire_types()).ok_or("tipos del servidor")?;
            for wire in arguments.iter().rev() {
                pop(stack, wire.kind())?;
            }
            match op {
                host::HostOp::Call => pop(stack, Ref)?,
                host::HostOp::Instanceof => {
                    pop(stack, Ref)?;
                }
                host::HostOp::Checkcast => {
                    pop(stack, Ref)?;
                    stack.push(Ref);
                }
                host::HostOp::Static => {
                    // A constructor's receiver is the `new` it initializes, whose copy stays.
                    if matches!(opcode, Opcode::Invokespecial(_)) {
                        pop(stack, Ref)?;
                        pop(stack, Ref)?;
                    }
                }
            }
            if returned != host::Wire::Void && op != host::HostOp::Checkcast {
                stack.push(returned.kind());
            }
        }
        Opcode::New(name)
            if context.plain.foreign.contains(name.as_ref())
                || context.plain.constructible.contains(name.as_ref()) =>
        {
            stack.push(Ref)
        }
        Opcode::Invokespecial(member) | Opcode::Invokevirtual(member)
            if exceptions::throwable_call(
                member,
                matches!(opcode, Opcode::Invokespecial(_)),
                context.plain,
            )
            .is_some() =>
        {
            let call = exceptions::throwable_call(
                member,
                matches!(opcode, Opcode::Invokespecial(_)),
                context.plain,
            )
            .expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::Invokespecial(member) | Opcode::Invokevirtual(member)
            if strings::builder_call(member, matches!(opcode, Opcode::Invokespecial(_)))
                .is_some() =>
        {
            let call = strings::builder_call(member, matches!(opcode, Opcode::Invokespecial(_)))
                .expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::Invokespecial(member)
        | Opcode::Invokevirtual(member)
        | Opcode::Invokeinterface(member, _)
            if maps::map_call(member, via(opcode), context.plain).is_some() =>
        {
            let call = maps::map_call(member, via(opcode), context.plain).expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::Invokespecial(member)
        | Opcode::Invokevirtual(member)
        | Opcode::Invokeinterface(member, _)
            if collections::collection_call(member, via(opcode), context.plain).is_some() =>
        {
            let call =
                collections::collection_call(member, via(opcode), context.plain).expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::Invokevirtual(member) if boxes::box_call(member, true).is_some() => {
            let (parameters, returned) =
                boxes::box_call(member, true).expect("llamada").signature();
            for &kind in parameters.iter().rev() {
                pop(stack, kind)?;
            }
            stack.push(returned);
        }
        Opcode::Getstatic(member) if boxes::constant(member).is_some() => stack.push(Ref),
        Opcode::Getstatic(member) if primitive_class(member).is_some() => stack.push(Ref),
        Opcode::Getstatic(member) if library::locale_constant(member).is_some() => stack.push(Ref),
        Opcode::Invokevirtual(member) | Opcode::Invokeinterface(member, _)
            if objects::class_call(member).is_some() =>
        {
            pop(stack, Ref)?;
            stack.push(if matches!(
                objects::class_call(member),
                Some(
                    objects::ClassCall::AssertionStatus
                        | objects::ClassCall::IsPrimitive
                        | objects::ClassCall::IsAnonymous
                        | objects::ClassCall::IsLocal
                        | objects::ClassCall::IsArray
                        | objects::ClassCall::IsInterface
                        | objects::ClassCall::IsEnum
                        | objects::ClassCall::IsSynthetic
                )
            ) {
                Int
            } else {
                Ref
            });
        }
        Opcode::Invokevirtual(member) | Opcode::Invokespecial(member)
            if library::random_call(member, context.plain).is_some() =>
        {
            let call = library::random_call(member, context.plain).expect("llamada");
            for &kind in call.parameters.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            if call.result != Kind::Void {
                stack.push(call.result);
            }
        }
        Opcode::Invokevirtual(member) if strings::string_call(member).is_some() => {
            let call = strings::string_call(member).expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            stack.push(returned);
        }
        Opcode::Invokeinterface(member, _) if strings::char_sequence_call(member).is_some() => {
            let call = strings::char_sequence_call(member).expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            stack.push(returned);
        }
        Opcode::Invokevirtual(member) | Opcode::Invokeinterface(member, _)
            if objects::object_call(member, context.plain).is_some() =>
        {
            let call = objects::object_call(member, context.plain).expect("llamada");
            let (arguments, returned) = call.signature();
            for &kind in arguments.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            stack.push(returned);
        }
        Opcode::Invokespecial(member)
        | Opcode::Invokevirtual(member)
        | Opcode::Invokeinterface(member, _)
            if context
                .plain
                .classes
                .contains_key(member.class_name.as_ref())
                || context.plain.hosted_target(member).is_some()
                || (matches!(opcode, Opcode::Invokespecial(_))
                    && context.plain.hosted_special(member).is_some())
                || (matches!(opcode, Opcode::Invokeinterface(..))
                    && context
                        .plain
                        .interfaces
                        .contains(member.class_name.as_ref()))
                // `Interface.super.m()` names the interface whose default it runs.
                || (matches!(opcode, Opcode::Invokespecial(_))
                    && context.plain.defaults.contains(member.class_name.as_ref())) =>
        {
            // No target at all, or a receiver whose method did not compile, reports
            // `UNSUPPORTED` when it comes.
            let targets = context
                .plain
                .dispatch(member, !matches!(opcode, Opcode::Invokespecial(_)))
                .unwrap_or_default();
            let (parameters, returned) = targets
                .iter()
                .find_map(|(_, target)| signatures.get(target))
                .cloned()
                .or_else(|| {
                    let (mut parameters, returned) =
                        method_kinds(&member.name_and_type.descriptor)?;
                    parameters.insert(0, Ref);
                    Some((parameters, returned))
                })
                .ok_or_else(|| "llamada a un método de objeto no compilado".to_owned())?;
            for &kind in parameters.iter().rev() {
                pop(stack, kind)?;
            }
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::Newarray(_) => {
            pop(stack, Int)?;
            stack.push(Ref);
        }
        // An element type the frontend does not model makes an array of `null`s: see
        // `OPAQUE_TAG`.
        Opcode::Anewarray(_) => {
            pop(stack, Int)?;
            stack.push(Ref);
        }
        Opcode::Arraylength => {
            pop(stack, Ref)?;
            stack.push(Int);
        }
        Opcode::Invokevirtual(member) if array_clone(member).is_some() => {
            pop(stack, Ref)?;
            stack.push(Ref);
        }
        Opcode::Iaload
        | Opcode::Baload
        | Opcode::Caload
        | Opcode::Saload
        | Opcode::Laload
        | Opcode::Faload
        | Opcode::Daload
        | Opcode::Aaload => {
            pop(stack, Int)?;
            pop(stack, Ref)?;
            stack.push(array_access(opcode).1);
        }
        Opcode::Iastore
        | Opcode::Bastore
        | Opcode::Castore
        | Opcode::Sastore
        | Opcode::Lastore
        | Opcode::Fastore
        | Opcode::Dastore
        | Opcode::Aastore => {
            pop(stack, array_access(opcode).1)?;
            pop(stack, Int)?;
            pop(stack, Ref)?;
        }
        Opcode::Getstatic(member) | Opcode::Putstatic(member) => {
            let field = context.statics.resolve(member);
            let known = field
                .as_ref()
                .and_then(|field| context.statics.fields.get(field))
                // Another class's field also when its `<clinit>` did not compile: the access
                // reports `UNSUPPORTED` then.
                .filter(|_| {
                    field
                        .as_ref()
                        .is_some_and(|(owner, _)| owner != class || callable.contains(owner))
                });
            // Any other field reports `UNSUPPORTED`.
            let kind = match known {
                Some(&(kind, _)) => kind,
                None => field_kind(&member.name_and_type.descriptor)
                    .ok_or_else(|| "campo estático fuera del perfil".to_owned())?,
            };
            if matches!(opcode, Opcode::Getstatic(_)) {
                stack.push(kind);
            } else {
                // A reference outside `<clinit>` passes `static_store_barrier` at run time.
                pop(stack, kind)?;
            }
        }
        Opcode::AconstNull | Opcode::Aload(_) => stack.push(Ref),
        Opcode::Astore(_) => pop(stack, Ref)?,
        Opcode::Athrow => pop(stack, Ref)?,
        Opcode::Monitorenter | Opcode::Monitorexit => pop(stack, Ref)?,
        Opcode::Invokedynamic(call)
            if context.plain.concats.contains_key(&(
                class.to_owned(),
                call.attr_index,
                call.name_and_type.descriptor.to_string(),
            )) =>
        {
            let pieces = &context.plain.concats[&(
                class.to_owned(),
                call.attr_index,
                call.name_and_type.descriptor.to_string(),
            )];
            for kind in pieces.iter().rev().filter_map(strings::Piece::kind) {
                pop(stack, kind)?;
            }
            stack.push(Ref);
        }
        Opcode::Invokedynamic(call)
            if context
                .plain
                .records
                .get(&(
                    class.to_owned(),
                    call.attr_index,
                    call.name_and_type.descriptor.to_string(),
                ))
                .is_some_and(|site| site.supported(context.plain)) =>
        {
            let site = &context.plain.records[&(
                class.to_owned(),
                call.attr_index,
                call.name_and_type.descriptor.to_string(),
            )];
            let (taken, returned) = site.signature();
            for &kind in taken.iter().rev() {
                pop(stack, kind)?;
            }
            stack.push(returned);
        }
        Opcode::Invokedynamic(call) => {
            // Any other bootstrap, or a lambda that did not compile, reports `UNSUPPORTED`.
            let (captured, returned) = match context.plain.lambdas.get(&(
                class.to_owned(),
                call.attr_index,
                call.name_and_type.descriptor.to_string(),
            )) {
                Some(lambda) => (lambda.captured.clone(), Ref),
                None => method_kinds(&call.name_and_type.descriptor)
                    .ok_or_else(|| opcode_name(opcode))?,
            };
            for &kind in captured.iter().rev() {
                pop(stack, kind)?;
            }
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        // `new` initializes the class first; one whose `<clinit>` did not compile reports
        // `UNSUPPORTED` there.
        Opcode::New(name) if context.plain.concrete.contains(name.as_ref()) => {
            stack.push(Ref);
        }
        Opcode::Checkcast(ObjectArrayType::BinaryName(name))
            if context.plain.is_reference(name.as_ref())
                && !context.plain.foreign.contains(name.as_ref()) =>
        {
            pop(stack, Ref)?;
            stack.push(Ref);
        }
        Opcode::Instanceof(ObjectArrayType::BinaryName(name))
            if context.plain.is_reference(name.as_ref())
                && !context.plain.foreign.contains(name.as_ref()) =>
        {
            pop(stack, Ref)?;
            stack.push(Int);
        }
        // A field of a class the frontend does not model reports `UNSUPPORTED`.
        Opcode::Getfield(member) => {
            let kind = field_of(context.plain, member)
                .map(|&(kind, ..)| kind)
                .or_else(|| field_kind(&member.name_and_type.descriptor))
                .ok_or_else(|| "campo fuera de las clases simples".to_owned())?;
            pop(stack, Ref)?;
            stack.push(kind);
        }
        Opcode::Putfield(member) => {
            let kind = field_of(context.plain, member)
                .map(|&(kind, ..)| kind)
                .or_else(|| field_kind(&member.name_and_type.descriptor))
                .ok_or_else(|| "campo fuera de las clases simples".to_owned())?;
            pop(stack, kind)?;
            pop(stack, Ref)?;
        }
        Opcode::Ifnull(_) | Opcode::Ifnonnull(_) => pop(stack, Ref)?,
        Opcode::IfAcmpeq(_) | Opcode::IfAcmpne(_) => {
            pop(stack, Ref)?;
            pop(stack, Ref)?;
        }
        Opcode::Areturn if result == Ref => pop(stack, Ref)?,
        Opcode::Return if result == Kind::Void => {}
        // Calls, objects and casts of what the frontend does not model report `UNSUPPORTED`.
        Opcode::Invokevirtual(member)
        | Opcode::Invokeinterface(member, _)
        | Opcode::Invokespecial(member) => {
            let (parameters, returned) = method_kinds(&member.name_and_type.descriptor)
                .ok_or_else(|| opcode_name(opcode))?;
            for &kind in parameters.iter().rev() {
                pop(stack, kind)?;
            }
            pop(stack, Ref)?;
            if returned != Kind::Void {
                stack.push(returned);
            }
        }
        Opcode::New(_) => stack.push(Ref),
        Opcode::Checkcast(ObjectArrayType::BinaryName(_)) => {
            pop(stack, Ref)?;
            stack.push(Ref);
        }
        Opcode::Instanceof(ObjectArrayType::BinaryName(_)) => {
            pop(stack, Ref)?;
            stack.push(Int);
        }
        // Arrays: see `array_test`.
        Opcode::Checkcast(ObjectArrayType::ArrayType(_)) => {
            pop(stack, Ref)?;
            stack.push(Ref);
        }
        Opcode::Instanceof(ObjectArrayType::ArrayType(_)) => {
            pop(stack, Ref)?;
            stack.push(Int);
        }
        other => return Err(opcode_name(other)),
    }
    Ok(())
}

/// `clone()` of an array: the element its copy moves.
/// `Arrays.copyOf(T[], int)`: a copy with the original's tag, so of its type, as the JDK's.
fn is_copy_of(member: &MemberRef<'_>) -> bool {
    member.class_name == "java/util/Arrays"
        && member.name_and_type.name == "copyOf"
        && member.name_and_type.descriptor == "([Ljava/lang/Object;I)[Ljava/lang/Object;"
}

fn array_clone(member: &MemberRef<'_>) -> Option<Element> {
    let element = member.class_name.strip_prefix('[')?;
    if member.name_and_type.name != "clone"
        || member.name_and_type.descriptor != "()Ljava/lang/Object;"
    {
        return None;
    }
    Some(match element.as_bytes().first()? {
        b'Z' => Element::Boolean,
        b'B' => Element::Byte,
        b'C' => Element::Char,
        b'S' => Element::Short,
        b'I' => Element::Int,
        b'J' => Element::Long,
        b'F' => Element::Float,
        b'D' => Element::Double,
        _ => Element::Ref,
    })
}

/// `checkcast` to the array type a `clone()` just returned, as `values()` of an enum does.
fn casts_clone(previous: &Opcode<'_>, opcode: &Opcode<'_>) -> bool {
    use cafebabe::constant_pool::ObjectArrayType;
    let (Opcode::Invokevirtual(member), Opcode::Checkcast(ObjectArrayType::ArrayType(target))) =
        (previous, opcode)
    else {
        return false;
    };
    array_clone(member).is_some() && member.class_name == target.to_string()
}

/// `anewarray` of a plain class, or of arrays of primitives or plain classes.
fn array_element_plain(
    element: &cafebabe::constant_pool::ObjectArrayType<'_>,
    plain: &Plain,
) -> bool {
    use cafebabe::constant_pool::ObjectArrayType;
    match element {
        ObjectArrayType::BinaryName(name) => plain.is_reference(name),
        ObjectArrayType::ArrayType(descriptor) => kind_of(descriptor, plain).is_some(),
    }
}

/// The element of an array load or store and the kind it moves on the stack. `baload` serves
/// byte and boolean arrays; the header tag tells them apart for `bastore`.
const fn array_access(opcode: &Opcode<'_>) -> (Element, Kind) {
    match opcode {
        Opcode::Baload | Opcode::Bastore => (Element::Byte, Kind::Int),
        Opcode::Caload | Opcode::Castore => (Element::Char, Kind::Int),
        Opcode::Saload | Opcode::Sastore => (Element::Short, Kind::Int),
        Opcode::Laload | Opcode::Lastore => (Element::Long, Kind::Long),
        Opcode::Faload | Opcode::Fastore => (Element::Float, Kind::Float),
        Opcode::Daload | Opcode::Dastore => (Element::Double, Kind::Double),
        Opcode::Aaload | Opcode::Aastore => (Element::Ref, Kind::Ref),
        _ => (Element::Int, Kind::Int),
    }
}

fn opcode_name(opcode: &Opcode<'_>) -> String {
    let text = format!("{opcode:?}");
    text.split(['(', ' ', '{']).next().unwrap_or("?").to_owned()
}

fn jump_targets(opcode: &Opcode<'_>) -> Vec<i32> {
    match opcode {
        Opcode::Tableswitch(table) => std::iter::once(table.default)
            .chain(table.jumps.iter().copied())
            .collect(),
        Opcode::Lookupswitch(table) => std::iter::once(table.default)
            .chain(table.match_offsets.iter().map(|&(_, delta)| delta))
            .collect(),
        other => jump_target(other).into_iter().collect(),
    }
}

fn jump_target(opcode: &Opcode<'_>) -> Option<i32> {
    match opcode {
        Opcode::Goto(delta)
        | Opcode::Ifeq(delta)
        | Opcode::Ifne(delta)
        | Opcode::Iflt(delta)
        | Opcode::Ifge(delta)
        | Opcode::Ifgt(delta)
        | Opcode::Ifle(delta)
        | Opcode::IfIcmpeq(delta)
        | Opcode::IfIcmpne(delta)
        | Opcode::IfIcmplt(delta)
        | Opcode::IfIcmpge(delta)
        | Opcode::IfIcmpgt(delta)
        | Opcode::IfIcmple(delta)
        | Opcode::Ifnull(delta)
        | Opcode::Ifnonnull(delta)
        | Opcode::IfAcmpeq(delta)
        | Opcode::IfAcmpne(delta) => Some(*delta),
        _ => None,
    }
}

const fn ends_block(opcode: &Opcode<'_>) -> bool {
    matches!(
        opcode,
        Opcode::Goto(_)
            | Opcode::Tableswitch(_)
            | Opcode::Lookupswitch(_)
            | Opcode::Ireturn
            | Opcode::Lreturn
            | Opcode::Freturn
            | Opcode::Dreturn
            | Opcode::Areturn
            | Opcode::Return
            | Opcode::Athrow
    )
}

/// The instruction index a jump at `index` reaches.
fn target_index(code: &[(usize, Opcode<'_>)], index: usize, delta: i32) -> Option<usize> {
    let destination = code[index].0.checked_add_signed(delta as isize)?;
    code.binary_search_by_key(&destination, |step| step.0).ok()
}

/// Abstract interpretation: the stack kinds at the start of every block leader.
fn entry_stacks(
    candidate: &Candidate<'_, '_>,
    context: &Context<'_>,
) -> std::result::Result<BTreeMap<usize, Vec<Kind>>, String> {
    let class = candidate.class.as_str();
    let code = candidate.code;
    let mut leaders = BTreeSet::from([0]);
    for (index, (_, opcode)) in code.iter().enumerate() {
        let targets = jump_targets(opcode);
        for &delta in &targets {
            leaders.insert(target_index(code, index, delta).ok_or("salto inválido")?);
        }
        if (!targets.is_empty() || ends_block(opcode)) && index + 1 < code.len() {
            leaders.insert(index + 1);
        }
    }
    let mut stacks: BTreeMap<usize, Vec<Kind>> = BTreeMap::from([(0, Vec::new())]);
    let mut work = vec![0];
    // A handler starts with only the exception on the stack.
    for handler in &candidate.handlers {
        leaders.insert(handler.target);
        if stacks.insert(handler.target, vec![Kind::Ref]).is_none() {
            work.push(handler.target);
        }
    }
    let merge = |stacks: &mut BTreeMap<usize, Vec<Kind>>,
                 work: &mut Vec<usize>,
                 at: usize,
                 stack: &[Kind]|
     -> std::result::Result<(), String> {
        match stacks.get(&at) {
            Some(existing) if existing.as_slice() == stack => Ok(()),
            Some(_) => Err("pilas distintas al unirse".to_owned()),
            None => {
                stacks.insert(at, stack.to_vec());
                work.push(at);
                Ok(())
            }
        }
    };
    while let Some(start) = work.pop() {
        let mut stack = stacks[&start].clone();
        let mut index = start;
        loop {
            let opcode = &code[index].1;
            if index != start && casts_clone(&code[index - 1].1, opcode) {
                // The clone's own type: the cast cannot fail.
            } else {
                step(opcode, &mut stack, class, context, candidate.result).map_err(|reason| {
                    // With `PUMPKIN_AOT_TRACE`, where: the reason alone keys the rejection counts.
                    if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
                        format!("{reason} @{} {opcode:?} {stack:?}", code[index].0)
                    } else {
                        reason
                    }
                })?;
            }
            if stack.len() > 64 {
                return Err("pila demasiado profunda".to_owned());
            }
            for delta in jump_targets(opcode) {
                let target = target_index(code, index, delta).ok_or("salto inválido")?;
                merge(&mut stacks, &mut work, target, &stack)?;
            }
            if ends_block(opcode) {
                break;
            }
            index += 1;
            if index >= code.len() {
                return Err("el método termina sin retorno".to_owned());
            }
            if leaders.contains(&index) {
                merge(&mut stacks, &mut work, index, &stack)?;
                break;
            }
        }
    }
    Ok(stacks)
}

fn candidates<'a, 'bytes>(
    class: &'a ClassFile<'bytes>,
    plain: &Plain,
    rejected: &mut BTreeMap<String, usize>,
) -> Vec<Candidate<'a, 'bytes>> {
    let mut found = Vec::new();
    let is_plain = plain.classes.contains_key(&class.this_class.to_string())
        || plain.defaults.contains(&class.this_class.to_string());
    let hosted = plain.hosted.contains(&*class.this_class);
    for method in &class.methods {
        let is_static = method.access_flags.contains(MethodAccessFlags::STATIC);
        // Instance methods and constructors only of plain classes, whose objects the arena holds,
        // and the instance methods of hosted classes, whose objects are the server's.
        // A hosted class that is not constructible compiles its constructors as well: the
        // server makes the object (`mixins::hosted_constructors`) and they run on it.
        let constructor_runs = !plain.constructible.contains(&*class.this_class);
        if (!is_static && !is_plain && !(hosted && (method.name != "<init>" || constructor_runs)))
            // `synchronized` stays: see `Monitorenter`.
            || method
                .access_flags
                .intersects(MethodAccessFlags::NATIVE | MethodAccessFlags::ABSTRACT)
            || (method.name.starts_with('<')
                && !(method.name == "<init>" && !is_static)
                && !(method.name == "<clinit>" && is_static))
        {
            continue;
        }
        let parameters: Option<Vec<Kind>> = (!is_static)
            .then_some(Some(Kind::Ref))
            .into_iter()
            .chain(
                method
                    .descriptor
                    .parameters
                    .iter()
                    .map(|parameter| opaque_kind(parameter, plain)),
            )
            .collect();
        let result = match &method.descriptor.return_type {
            ReturnDescriptor::Return(field) => opaque_kind(field, plain),
            ReturnDescriptor::Void => Some(Kind::Void),
        };
        let (Some(parameters), Some(result)) = (parameters, result) else {
            continue;
        };
        let Ok(body) = unique_code_body(method) else {
            *rejected.entry("sin cuerpo único".to_owned()).or_default() += 1;
            continue;
        };
        let Some(code) = body.bytecode.as_ref() else {
            continue;
        };
        let index_of = |pc: u16| {
            let pc = usize::from(pc);
            code.opcodes
                .binary_search_by_key(&pc, |(offset, _)| *offset)
                .ok()
                .or_else(|| {
                    (pc >= code.opcodes.last().map_or(0, |(offset, _)| *offset))
                        .then_some(code.opcodes.len())
                })
        };
        let handlers: Option<Vec<exceptions::Handler>> = body
            .exception_table
            .iter()
            .filter(|entry| {
                // A class the frontend does not model never catches: every exception the
                // module throws is of a modelled class, whose superclasses are modelled too.
                entry.catch_type.as_ref().is_none_or(|class| {
                    plain.classes.contains_key(class.as_ref())
                        && plain.is_a(class.as_ref(), "java/lang/Throwable")
                })
            })
            .map(|entry| {
                let catch = entry.catch_type.as_ref().map(ToString::to_string);
                Some(exceptions::Handler {
                    start: index_of(entry.start_pc)?,
                    end: index_of(entry.end_pc)?,
                    target: index_of(entry.handler_pc)
                        .filter(|&target| target < code.opcodes.len())?,
                    catch,
                })
            })
            .collect();
        let Some(handlers) = handlers else {
            *rejected
                .entry("manejador de una excepción fuera del perfil".to_owned())
                .or_default() += 1;
            continue;
        };
        // A mod's registration `<clinit>` is long straight code (Cobblemon's blocks: 6 000
        // instructions); the bound keeps a pathological method from stalling the compile.
        if code.opcodes.len() > 32_768 {
            *rejected
                .entry("método demasiado largo".to_owned())
                .or_default() += 1;
            continue;
        }
        found.push(Candidate {
            class: class.this_class.to_string(),
            method,
            parameters,
            result,
            code: &code.opcodes,
            max_locals: body.max_locals,
            handlers,
        });
    }
    found
}

fn key(candidate: &Candidate<'_, '_>) -> Key {
    (
        candidate.class.clone(),
        candidate.method.name.to_string(),
        candidate.method.descriptor.to_string(),
    )
}

fn calls(candidate: &Candidate<'_, '_>, plain: &Plain) -> BTreeSet<Key> {
    // A collection interface call may reach the JAR's own implementations.
    let foreign: Vec<Key> = candidate
        .code
        .iter()
        .filter_map(|(_, opcode)| match opcode {
            Opcode::Invokeinterface(member, _)
                if collections::foreign_implementors(plain, &member.class_name)
                    && (collections::collection_call(member, via(opcode), plain).is_some()
                        || maps::map_call(member, via(opcode), plain).is_some()) =>
            {
                Some(member)
            }
            _ => None,
        })
        .flat_map(|member| {
            let key = member_key(member);
            plain
                .receivers(&key.0)
                .filter(|class| !collections::modelled(class))
                .filter_map(|class| plain.resolve(class, &key.1, &key.2))
                .collect::<Vec<_>>()
        })
        .collect();
    candidate
        .code
        .iter()
        .flat_map(|(_, opcode)| match opcode {
            // A call through `Object` or a list search can reach every override of `equals`.
            Opcode::Invokevirtual(member) | Opcode::Invokeinterface(member, _)
                if objects::object_call(member, plain).is_some()
                    || matches!(
                        collections::collection_call(member, via(opcode), plain),
                        Some(
                            collections::CollectionCall::Contains
                                | collections::CollectionCall::IndexOf
                                | collections::CollectionCall::RemoveObject
                        )
                    )
                    || maps::map_call(member, via(opcode), plain)
                        .is_some_and(maps::MapCall::compares)
                    || (collections::shared(member)
                        && matches!(
                            collections::collection_call(member, via(opcode), plain),
                            Some(
                                collections::CollectionCall::Contains
                                    | collections::CollectionCall::Add
                                    | collections::CollectionCall::RemoveObject
                                    | collections::CollectionCall::IteratorRemove
                            )
                        )) =>
            {
                // Keys hash and compare: both overrides are reachable.
                let mut reached = objects::overrides(plain, objects::EQUALS);
                reached.extend(objects::overrides(plain, objects::HASH_CODE));
                reached.extend(objects::overrides(plain, objects::TO_STRING));
                // `compute*` and `merge` call the functions they are given.
                if maps::map_call(member, via(opcode), plain).is_some_and(maps::MapCall::applies) {
                    reached.extend(function_targets(plain));
                }
                // A map behind `Map` may be a `TreeMap`, which compares its keys.
                if maps::map_call(member, via(opcode), plain).is_some() {
                    reached.extend(comparison_targets(plain));
                }
                reached
            }
            // `Objects.equals`, `hashCode` and `hash` reach every `equals` and `hashCode`.
            Opcode::Invokestatic(member)
                if objects::objects_call(member).is_some_and(objects::ObjectsCall::compares) =>
            {
                let mut reached = objects::overrides(plain, objects::EQUALS);
                reached.extend(objects::overrides(plain, objects::HASH_CODE));
                reached
            }
            // `String.valueOf(object)` and `"" + object` reach every `toString`.
            Opcode::Invokestatic(member)
                if matches!(strings::static_call(member), Some(strings::Piece::Object)) =>
            {
                objects::overrides(plain, objects::TO_STRING)
            }
            Opcode::Invokedynamic(call)
                if plain.records.contains_key(&(
                    candidate.class.clone(),
                    call.attr_index,
                    call.name_and_type.descriptor.to_string(),
                )) =>
            {
                let site = &plain.records[&(
                    candidate.class.clone(),
                    call.attr_index,
                    call.name_and_type.descriptor.to_string(),
                )];
                objects::overrides(plain, site.reaches())
            }
            Opcode::Invokedynamic(call)
                if plain
                    .concats
                    .get(&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    ))
                    .is_some_and(|pieces| {
                        pieces
                            .iter()
                            .any(|piece| matches!(piece, strings::Piece::Object))
                    }) =>
            {
                objects::overrides(plain, objects::TO_STRING)
            }
            Opcode::Invokespecial(member)
            | Opcode::Invokevirtual(member)
            | Opcode::Invokeinterface(member, _)
                if !is_object_init(member)
                    && (plain.classes.contains_key(member.class_name.as_ref())
                        || plain.hosted_target(member).is_some()
                        || (matches!(opcode, Opcode::Invokespecial(_))
                            && plain.hosted_special(member).is_some())
                        || plain.interfaces.contains(member.class_name.as_ref())) =>
            {
                plain
                    .dispatch(member, !matches!(opcode, Opcode::Invokespecial(_)))
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(_, target)| target)
                    .collect()
            }
            Opcode::Invokestatic(member)
            | Opcode::Invokespecial(member)
            | Opcode::Invokevirtual(member)
                if math_call(member).is_none()
                    && library::library_call(member).is_none()
                    && boxes::box_call(member, false).is_none()
                    && strings::static_call(member).is_none()
                    && objects::objects_call(member).is_none()
                    && collections::list_factory(member).is_none()
                    && !is_object_init(member) =>
            {
                vec![member_key(member)]
            }
            _ => Vec::new(),
        })
        .chain(foreign)
        .collect()
}

/// A lambda's interface method exists while its target is compiled.
fn lambda_signatures(
    plain: &Plain,
    compiled: &impl Fn(&Key) -> bool,
) -> Vec<(Key, (Vec<Kind>, Kind))> {
    plain
        .lambdas
        .values()
        .filter(|lambda| compiled(&lambda.target) || library::library_key(&lambda.target).is_some())
        .map(|lambda| {
            let parameters = std::iter::once(Kind::Ref)
                .chain(lambda.parameters.iter().copied())
                .collect();
            (lambda.method.clone(), (parameters, lambda.result))
        })
        .collect()
}

/// Whether a method becomes an entry point. Entry points take and return primitives, strings
/// and server objects, so no object outlives the call's arena; a `void` one returns nothing.
fn entry_point(candidate: &Candidate<'_, '_>, plain: &Plain, added: &BTreeSet<Key>) -> bool {
    let is_static = candidate
        .method
        .access_flags
        .contains(MethodAccessFlags::STATIC);
    // A hosted class's methods are what the server calls on its objects; they may return one.
    let hosted = !is_static && plain.hosted.contains(&candidate.class);
    // Minecraft's classes that compile with a mod and still cross in the overrides the server
    // calls on its blocks, items and features: who acts, where, and what came of it.
    const CROSSING: [&str; 21] = [
        "net/minecraft/world/entity/Entity",
        "net/minecraft/world/entity/LivingEntity",
        "net/minecraft/world/entity/player/Player",
        "net/minecraft/world/entity/SlotAccess",
        "net/minecraft/world/inventory/ClickAction",
        "net/minecraft/world/inventory/Slot",
        "net/minecraft/world/phys/BlockHitResult",
        "net/minecraft/world/InteractionResult",
        "net/minecraft/world/InteractionResultHolder",
        "net/minecraft/world/ItemInteractionResult",
        "net/minecraft/core/BlockPos",
        "net/minecraft/core/Direction",
        "net/minecraft/world/item/context/BlockPlaceContext",
        "net/minecraft/world/item/context/UseOnContext",
        "net/minecraft/world/level/block/RenderShape",
        "net/minecraft/world/level/block/entity/BlockEntity",
        "net/minecraft/world/level/block/entity/BlockEntityTicker",
        "net/minecraft/world/level/levelgen/feature/FeaturePlaceContext",
        "net/minecraft/world/phys/shapes/CollisionContext",
        "net/minecraft/world/phys/shapes/VoxelShape",
        // Who takes the drops of an exploded block.
        "java/util/function/BiConsumer",
    ];
    let crossing: &[&str] = if hosted && host::against_minecraft(&plain.host_classes) { &CROSSING } else { &[] };
    let returns_foreign = match &candidate.method.descriptor.return_type {
        ReturnDescriptor::Return(field) => matches!(
            (&field.field_type, field.dimensions),
            (FieldType::Object(name), 0) if plain.foreign.contains(&**name) || crossing.contains(&&**name)
        ),
        ReturnDescriptor::Void => false,
    };
    // A server mixin's handler takes what the server has at its injection point: server
    // objects, or `null` for what Pumpkin has no counterpart of.
    let handler = (hosted || is_static) && plain.server_mixins.contains(&candidate.class);
    // A static lambda body of a mod, which the server runs with the words the lambda captured
    // (the module's objects and arrays) and hands back what it makes, as a config's default;
    // also a method a reference names, as a codec's `WorldTargets::load`.
    // Only a mod the server installs (server mixins, NeoForge, Fabric entrypoints): the
    // measured sets keep theirs.
    // A body that captures `this` takes it first, as the lambda's first captured word.
    let lambda_body = host::against_minecraft(&plain.host_classes)
        && (!plain.server_mixins.is_empty() || plain.neoforge || plain.installed)
        && plain
            .lambda_targets
            .get_or_init(|| {
                plain
                    .lambdas
                    .values()
                    .map(|lambda| (lambda.target.clone(), lambda.instance))
                    .collect()
            })
            .contains(&(key(candidate), !is_static));
    // What a mod's code calls on its own object and the server hands to the class it is of
    // (`createMultiBlockEntity`): the words cross untouched.
    let redefined = host::against_minecraft(&plain.host_classes)
        && (!plain.server_mixins.is_empty() || plain.neoforge || plain.installed)
        && plain.redefined.contains(&key(candidate));
    // A NeoForge listener the server calls by its annotation, on its object if not static.
    let subscriber = plain.subscribers.contains(&key(candidate));
    // A JAR enum the server reads as `StringRepresentable` (the values of a block's
    // `EnumProperty`): its constants and their serialized names.
    let representable = host::against_minecraft(&plain.host_classes)
        && server_representable(candidate, plain);
    !added.contains(&key(candidate))
        && candidate.method.name != "<clinit>"
        && (is_static || hosted || lambda_body || subscriber || representable)
        && (handler
            || lambda_body
            || redefined
            || representable
            || subscriber
            || host::exportable(
                &candidate.method.descriptor.to_string(),
                &plain.foreign.union(&plain.mixed).cloned().collect(),
            )
            // Against Minecraft's types the server also passes `Object`s: its own or the
            // module's, as a command's exception argument.
            || (host::against_minecraft(&plain.host_classes)
                && host::exportable(&candidate.method.descriptor.to_string(), &{
                    let mut types = plain.foreign.clone();
                    types.insert("java/lang/Object".to_owned());
                    types.extend(crossing.iter().map(|name| (*name).to_owned()));
                    types
                })))
        && (candidate.result != Kind::Ref
            || lambda_body
            || redefined
            || representable
            || subscriber
            // A redirect's handler returns what the call it replaces did, for the server.
            || handler
            || ((hosted || (is_static && host::against_minecraft(&plain.host_classes)))
                && returns_foreign)
            // A plugin's completions, a list the server reads before the call's arena goes.
            || ((hosted || plain.subscribers.contains(&key(candidate)))
                && plain.neoforge
                && matches!(&candidate.method.descriptor.return_type,
                    ReturnDescriptor::Return(field) if field.dimensions == 0
                        && matches!(&field.field_type, FieldType::Object(name) if &**name == "java/util/List")))
            // A lambda's body or bridge the server runs, as a builder's `Configuration::new`:
            // what it makes is the module's, which the server hands back untouched.
            || (is_static
                && candidate
                    .method
                    .access_flags
                    .contains(MethodAccessFlags::SYNTHETIC)
                && host::against_minecraft(&plain.host_classes)))
}

/// `values()` and `getSerializedName()` of a JAR enum that implements the server's
/// `StringRepresentable`: what `EnumProperty.create(name, Foo.class)` reads of it.
fn server_representable(candidate: &Candidate<'_, '_>, plain: &Plain) -> bool {
    const REPRESENTABLE: &str = "net/minecraft/util/StringRepresentable";
    let class = candidate.class.as_str();
    let is_enum = plain.supers.get(class).is_some_and(|parent| parent == "java/lang/Enum");
    if !is_enum || !plain.implements.get(class).is_some_and(|all| all.contains(REPRESENTABLE)) {
        return false;
    }
    let descriptor = candidate.method.descriptor.to_string();
    let is_static = candidate.method.access_flags.contains(MethodAccessFlags::STATIC);
    match candidate.method.name.as_ref() {
        "values" => is_static && descriptor == format!("()[L{class};"),
        "getSerializedName" => !is_static && descriptor == "()Ljava/lang/String;",
        _ => false,
    }
}

/// The candidates an entry point can reach, so only those are typed and compiled: calls,
/// lambdas and their targets, the `<clinit>` chain of each class used, and the `equals`,
/// `hashCode`, `toString` and `compareTo` overrides the collections and helpers may call. An
/// instance method only runs on an object, and entry points take no objects but strings and
/// the server's, so an edge to one waits until some class that inherits it is instantiated
/// (rapid type analysis).
fn reachable<'a, 'bytes>(
    candidates: Vec<Candidate<'a, 'bytes>>,
    plain: &Plain,
    classes: &BTreeMap<String, ClassInfo>,
    exported: Option<&BTreeSet<String>>,
    added: &BTreeSet<Key>,
) -> Vec<Candidate<'a, 'bytes>> {
    let by_key: HashMap<Key, usize> = candidates
        .iter()
        .enumerate()
        .map(|(at, candidate)| (key(candidate), at))
        .collect();
    let helpers = [
        objects::EQUALS,
        objects::HASH_CODE,
        objects::TO_STRING,
        ("compareTo", "(Ljava/lang/Object;)I"),
    ];
    // A class's initialization runs its superclasses' and the superinterfaces that declare a
    // default method (JLS 12.4.2, step 7).
    let initializers = |class: &str| {
        let clinit = |name: String| (name, "<clinit>".to_owned(), "()V".to_owned());
        let mut chain = Vec::new();
        let mut current = Some(class.to_owned());
        while let Some(name) = current {
            chain.extend(default_superinterfaces(&name, classes).into_iter().map(clinit));
            chain.push(clinit(name.clone()));
            current = classes.get(&name).and_then(|info| info.super_class.clone());
        }
        chain
    };
    let instance = |edge: &Key| {
        by_key.get(edge).is_some_and(|&at| {
            let method = candidates[at].method;
            !method.access_flags.contains(MethodAccessFlags::STATIC) && method.name != "<init>"
        })
    };
    let mut seen: BTreeSet<Key> = BTreeSet::new();
    let mut work: Vec<Key> = Vec::new();
    // Classes and interfaces some instantiated class is an instance of, and the edges that
    // wait for one.
    let mut live: BTreeSet<String> = BTreeSet::new();
    let mut pending: HashMap<String, Vec<Key>> = HashMap::new();
    let reach = |edge: Key,
                 live: &BTreeSet<String>,
                 pending: &mut HashMap<String, Vec<Key>>,
                 seen: &mut BTreeSet<Key>,
                 work: &mut Vec<Key>| {
        if seen.contains(&edge) {
            return;
        }
        if instance(&edge) && !live.contains(&edge.0) {
            pending.entry(edge.0.clone()).or_default().push(edge);
        } else {
            seen.insert(edge.clone());
            work.push(edge);
        }
    };
    let instantiate = |class: &str,
                       live: &mut BTreeSet<String>,
                       pending: &mut HashMap<String, Vec<Key>>,
                       released: &mut Vec<Key>| {
        let owners = plain
            .chain(class)
            .map(ToOwned::to_owned)
            .chain(plain.implements.get(class).into_iter().flatten().cloned())
            .chain(plain.hosted_implements.get(class).into_iter().flatten().cloned())
            .collect::<Vec<_>>();
        for owner in owners {
            if live.insert(owner.clone()) {
                released.extend(pending.remove(&owner).unwrap_or_default());
            }
        }
    };
    // The server holds the objects of hosted classes: they are live from the start.
    let mut released = Vec::new();
    for class in &plain.hosted {
        instantiate(class, &mut live, &mut pending, &mut released);
    }
    for candidate in &candidates {
        let collection_helper = candidate.class == "pumpkin/library/Lists"
            && matches!(
                candidate.method.name.as_ref(),
                "listEquals"
                    | "listHashCode"
                    | "setEquals"
                    | "setHashCode"
                    | "mapEquals"
                    | "mapHashCode"
                    | "entryEquals"
                    | "entryHashCode"
            );
        let root = collection_helper
            || exported
                .is_none_or(|own| own.contains(&candidate.class) || candidate.class == "pumpkin/library/HostStreams")
                && entry_point(candidate, plain, added)
            || helpers.contains(&(
                candidate.method.name.as_ref(),
                candidate.method.descriptor.to_string().as_str(),
            ));
        if root {
            reach(key(candidate), &live, &mut pending, &mut seen, &mut work);
        }
    }
    while let Some(next) = work.pop() {
        let Some(&at) = by_key.get(&next) else {
            continue;
        };
        let candidate = &candidates[at];
        let mut edges: Vec<Key> = calls(candidate, plain).into_iter().collect();
        edges.extend(initializers(&candidate.class));
        let mut made: Vec<String> = Vec::new();
        for (_, opcode) in candidate.code {
            match opcode {
                Opcode::New(name) => {
                    edges.extend(initializers(name));
                    made.push(name.to_string());
                }
                Opcode::Getstatic(member)
                | Opcode::Putstatic(member)
                | Opcode::Invokestatic(member) => {
                    edges.extend(initializers(&member.class_name));
                }
                Opcode::Invokedynamic(call) => {
                    if let Some(lambda) = plain.lambdas.get(&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )) {
                        edges.push(lambda.method.clone());
                        edges.push(lambda.target.clone());
                        made.push(lambda.class.clone());
                        if let Some(class) = &lambda.construct {
                            edges.extend(initializers(class));
                            made.push(class.clone());
                        }
                    }
                }
                _ => {}
            }
        }
        let mut released = Vec::new();
        for class in made {
            instantiate(&class, &mut live, &mut pending, &mut released);
        }
        for edge in edges.into_iter().chain(released) {
            reach(edge, &live, &mut pending, &mut seen, &mut work);
        }
    }
    candidates
        .into_iter()
        .filter(|candidate| seen.contains(&key(candidate)))
        .collect()
}

/// The nodes on a cycle: Tarjan's strongly connected components, iterative and linear in the
/// graph, since a search from every node takes hours on Minecraft's.
fn on_cycles(graph: &BTreeMap<Key, BTreeSet<Key>>) -> BTreeSet<Key> {
    let nodes: Vec<&Key> = graph.keys().collect();
    let position: HashMap<&Key, usize> = nodes
        .iter()
        .enumerate()
        .map(|(at, &node)| (node, at))
        .collect();
    let edges: Vec<Vec<usize>> = nodes
        .iter()
        .map(|node| {
            graph[*node]
                .iter()
                .filter_map(|target| position.get(target).copied())
                .collect()
        })
        .collect();
    let unvisited = usize::MAX;
    let mut index = vec![unvisited; nodes.len()];
    let mut low = vec![0; nodes.len()];
    let mut on_stack = vec![false; nodes.len()];
    let mut stack = Vec::new();
    let mut next = 0;
    let mut found = BTreeSet::new();
    for root in 0..nodes.len() {
        if index[root] != unvisited {
            continue;
        }
        index[root] = next;
        low[root] = next;
        next += 1;
        stack.push(root);
        on_stack[root] = true;
        let mut work = vec![(root, 0)];
        while let Some(top) = work.last_mut() {
            let node = top.0;
            if let Some(&target) = edges[node].get(top.1) {
                top.1 += 1;
                if index[target] == unvisited {
                    index[target] = next;
                    low[target] = next;
                    next += 1;
                    stack.push(target);
                    on_stack[target] = true;
                    work.push((target, 0));
                } else if on_stack[target] {
                    low[node] = low[node].min(index[target]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == index[node] {
                let mut component = Vec::new();
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    component.push(member);
                    if member == node {
                        break;
                    }
                }
                if component.len() > 1 || edges[node].contains(&node) {
                    found.extend(component.into_iter().map(|member| nodes[member].clone()));
                }
            }
        }
    }
    found
}

/// The methods of a class the frontend compiles: their stacks type-check and every call reaches
/// a compiled method. The methods on a call cycle go into `recursive`: they run behind a depth
/// count, since a native stack overflow would not be Java's `StackOverflowError`.
fn select<'a, 'bytes>(
    candidates: Vec<Candidate<'a, 'bytes>>,
    classes: &BTreeMap<String, ClassInfo>,
    plain: &Plain,
    statics: &Statics,
    rejected: &mut BTreeMap<String, usize>,
    recursive: &mut BTreeSet<Key>,
) -> Vec<(Candidate<'a, 'bytes>, BTreeMap<usize, Vec<Kind>>)> {
    let mut alive: BTreeMap<Key, Candidate<'a, 'bytes>> = candidates
        .into_iter()
        .map(|candidate| (key(&candidate), candidate))
        .collect();
    // Recursion: every method on a call cycle.
    let graph: BTreeMap<Key, BTreeSet<Key>> = alive
        .iter()
        .map(|(key, candidate)| (key.clone(), calls(candidate, plain)))
        .chain(plain.lambdas.values().map(|lambda| {
            (
                lambda.method.clone(),
                BTreeSet::from([lambda.target.clone()]),
            )
        }))
        .collect();
    let cycles = on_cycles(&graph);
    recursive.extend(alive.keys().filter(|key| cycles.contains(*key)).cloned());
    loop {
        let mut signatures: HashMap<Key, (Vec<Kind>, Kind)> = alive
            .iter()
            .map(|(key, candidate)| {
                (
                    key.clone(),
                    (candidate.parameters.clone(), candidate.result),
                )
            })
            .collect();
        signatures.extend(lambda_signatures(plain, &|key| alive.contains_key(key)));
        let callable = initializable(classes, &plain.host_classes, &|key| alive.contains_key(key));
        let context = Context {
            signatures,
            classes,
            callable: &callable,
            plain,
            statics,
        };
        let mut failed = Vec::new();
        let mut typed = Vec::new();
        for (key, candidate) in &alive {
            match entry_stacks(candidate, &context) {
                Ok(stacks) => typed.push((key.clone(), stacks)),
                Err(reason) => failed.push((key.clone(), reason)),
            }
        }
        if failed.is_empty() {
            let mut typed: BTreeMap<Key, BTreeMap<usize, Vec<Kind>>> = typed.into_iter().collect();
            return alive
                .into_iter()
                .map(|(key, candidate)| {
                    let stacks = typed.remove(&key).unwrap_or_default();
                    (candidate, stacks)
                })
                .collect();
        }
        for (key, reason) in failed {
            alive.remove(&key);
            if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
                eprintln!("REJECTED {}.{}{}: {reason}", key.0, key.1, key.2);
            }
            *rejected.entry(reason).or_default() += 1;
        }
    }
}

/// Functions generated before a batch of them compiles, which bounds the memory they take.
const PENDING_FUNCTIONS: usize = 2048;
/// From this many bodies on, the calls of a method share the choice of one (`dispatcher`).
const SHARED_DISPATCH: usize = 3;

/// Whether to name the functions a profile will show.
fn profiled() -> bool {
    ["PUMPKIN_AOT_TRACE", "PUMPKIN_AOT_PROFILE"].iter().any(|name| std::env::var_os(name).is_some())
}

struct Emitter<'m> {
    module: &'m mut ObjectModule,
    /// Generated functions that `flush` compiles and defines, in this order.
    pending: Vec<(FuncId, cranelift_codegen::Context)>,
    fmod: FuncId,
    fmodf: FuncId,
    calloc: FuncId,
    free: FuncId,
    /// Module data of each static field: its value, then whether a store reached it.
    statics: HashMap<(String, String), cranelift_module::DataId>,
    /// Fields whose one store is in their class's `<clinit>`: once stored, their value is the
    /// one Java holds, even when the rest of that initialization is refused.
    early: BTreeSet<(String, String)>,
    /// The last refusal site numbered, when tracing.
    refusal_sites: i64,
    /// The typed interface helpers numbered, when tracing.
    typed_helper_count: i64,
    /// Each class's initialization function, for classes whose own or a superclass's
    /// `<clinit>` runs.
    initializers: HashMap<String, FuncId>,
    /// Classes of the JAR whose `<clinit>` chain did not compile: a use from another class
    /// reports `UNSUPPORTED` where Java would initialize them.
    refusals: HashMap<String, FuncId>,
    /// The final primitive statics that a `<clinit>` computes from known values. A read
    /// initializes the class as a call does, so a refused initialization still gives the value
    /// Java's complete one stores, and a failed one throws.
    folded: HashMap<(String, String), fold::Folded>,
    /// Interned string literals by their UTF-16 units.
    strings: HashMap<Vec<u16>, cranelift_module::DataId>,
    /// The JDK's cached boxes, by box, and each box's class id.
    box_caches: HashMap<boxes::BoxType, cranelift_module::DataId>,
    box_ids: HashMap<boxes::BoxType, i64>,
    /// The class ids of each type tested, a bit each from the first (`member`).
    type_sets: HashMap<Vec<i64>, cranelift_module::DataId>,
    /// The function that calls each method of many bodies by its receiver's class.
    dispatchers: HashMap<Key, FuncId>,
    collection_helpers: Option<collections::CollectionHelpers>,
    iterator_id: i64,
    /// `List12`, `ListN`, `Arrays$ArrayList` and `EmptyList`, as `collections::OTHER_LISTS`.
    other_list_ids: [i64; 4],
    map_helpers: Option<maps::MapHelpers>,
    host: Option<host::HostData>,
    class_helpers: Option<objects::ClassHelpers>,
    /// `Locale.ROOT`, `ENGLISH`, `US` and `UK`.
    locales: Option<cranelift_module::DataId>,
    /// `objects::typed_interface_helper` by interface method.
    typed_helpers: HashMap<Key, FuncId>,
    map_ids: maps::MapIds,
    object_helpers: Option<objects::ObjectHelpers>,
    search: Option<collections::Search>,
    helpers: Option<strings::Helpers>,
    builder_helpers: Option<strings::BuilderHelpers>,
    string_id: i64,
    pattern_id: i64,
}

/// Exception status codes the exports return.
const ARITHMETIC: i64 = 1;
const NULL_POINTER: i64 = 2;
/// The call's objects did not fit in its arena: the case is outside the frontend, not Java.
const ARENA_FULL: i64 = 3;
/// A call's arena. The operating system zeroes its pages as the call first touches them, so
/// a large one costs what is used: a mod's End city layout of a thousand pieces needs several
/// megabytes.
pub(super) const ARENA_BYTES: i64 = 1 << 24;
const NEGATIVE_ARRAY_SIZE: i64 = 4;
const ARRAY_INDEX: i64 = 5;
/// A class whose `<clinit>` failed: Java's `ExceptionInInitializerError`, then
/// `NoClassDefFoundError` on later uses.
const INITIALIZATION_ERROR: i64 = 6;
const CLASS_CAST: i64 = 7;
/// How many `<clinit>`s run now, which the server reads: what they get from it stays with the
/// statics they fill, as in the permanent arena. The second word counts the monitors held
/// (`synchronized`), which the server reads to not give the module to another thread inside one.
pub(super) const INITIALIZING: &str = "pumpkin_aot_initializing";
/// The permanent arena `<clinit>` allocates in, which lives as long as the module. Its pages
/// are zeroed as they are first touched, so its size costs what is used: a mod whose
/// initializers, biome modifiers and listeners run there needs tens of megabytes, and the
/// reload of Cobblemon's data a couple of gigabytes, nearly all of it garbage.
/// What a run leaves unused there is given back at its end (`general_heap`).
// shortcut: an object that outlived its run is never freed; a full one reports `ARENA_FULL`.
// Mark it whole from the statics and the server's words when a mod runs long enough for that.
pub(super) const PERMANENT_BYTES: i64 = 4096 << 20;
const PERMANENT_ARENA: &str = "pumpkin_aot_permanent_arena";
/// In an arena's header, the function that gives it another block, 0 for a call's arena; and
/// in the permanent one's, where the block a reclaimable run fills starts (0 when none; see
/// `GeneralModule::in_reclaimable_arena`) and the function that notes a store from an older
/// object or a static. `general_runtime.c` has the whole header.
const ARENA_REFILL: i32 = 24;
const PERMANENT_MARK: i32 = exceptions::ARENA_HEADER;
const PERMANENT_STORED: i32 = exceptions::ARENA_HEADER + 16;
const PERMANENT_HEADER: usize = 20 * 8;
/// The last refusal site a traced module reached.
pub(super) const REFUSAL_SITE: &str = "pumpkin_aot_refusal_site";
/// With `PUMPKIN_AOT_TRACE`, the first `<clinit>` that threw in a call: `SITE n * 256 +` the
/// exception's status.
pub(crate) const INIT_FAILURE: &str = "pumpkin_aot_init_failure";

/// Calls a class's initialization function and returns at once if it failed.
/// After a call that may throw: leaves through the unwind block when the status is set.
fn key_text(key: &Key) -> String {
    format!("{}.{}{}", key.0, key.1, key.2)
}

/// With `PUMPKIN_AOT_TRACE` set, names the method and the operation the frontend compiles to
/// `UNSUPPORTED`, so a JAR's gaps show before it runs.
fn trace_refusal(candidate: &Candidate<'_, '_>, opcode: &Opcode<'_>) {
    if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
        eprintln!(
            "UNSUPPORTED {}.{}{}: {opcode:?}",
            candidate.class, candidate.method.name, candidate.method.descriptor
        );
    }
}

/// An operation the frontend does not model: `UNSUPPORTED`, then the usual status check. Its
/// operands are popped and its result is a zero nothing reads.
#[track_caller]
pub(super) fn refuse(builder: &mut FunctionBuilder<'_>, status: Value, result: Kind) {
    let code = builder.ins().iconst(types::I32, unsupported_code());
    builder.ins().store(MemFlagsData::new(), code, status, 0);
    propagate(builder, status, result);
}

/// `UNSUPPORTED`; with `PUMPKIN_AOT_TRACE`, plus 256 times the number of the frontend's line
/// that emits it (`UNSITE n file:line`), which the runtime decodes: it names refusals that
/// leave no site.
#[track_caller]
fn unsupported_code() -> i64 {
    if std::env::var_os("PUMPKIN_AOT_TRACE").is_none() {
        return exceptions::UNSUPPORTED;
    }
    traced(exceptions::UNSUPPORTED)
}

/// `code` plus 256 times the number of the frontend's line that emits it (`UNSITE n`).
#[track_caller]
fn traced(code: i64) -> i64 {
    static LINES: std::sync::Mutex<Vec<&'static std::panic::Location<'static>>> =
        std::sync::Mutex::new(Vec::new());
    let here = std::panic::Location::caller();
    let mut lines = LINES.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let number = match lines.iter().position(|line| *line == here) {
        Some(at) => at + 1,
        None => {
            lines.push(here);
            eprintln!("UNSITE {} {}:{}", lines.len(), here.file(), here.line());
            lines.len()
        }
    };
    code + 256 * number as i64
}

/// Each box class whose `TYPE` is a primitive type's `Class`, and that type's name.
const PRIMITIVE_CLASSES: [(&str, &str); 9] = [
    ("java/lang/Byte", "byte"),
    ("java/lang/Short", "short"),
    ("java/lang/Integer", "int"),
    ("java/lang/Long", "long"),
    ("java/lang/Float", "float"),
    ("java/lang/Double", "double"),
    ("java/lang/Boolean", "boolean"),
    ("java/lang/Character", "char"),
    ("java/lang/Void", "void"),
];

/// The primitive type `getstatic Integer.TYPE` and its kin read.
fn primitive_class(member: &MemberRef<'_>) -> Option<&'static str> {
    (member.name_and_type.name == "TYPE" && member.name_and_type.descriptor == "Ljava/lang/Class;")
        .then(|| PRIMITIVE_CLASSES.iter().find(|(owner, _)| *owner == member.class_name.as_ref()))
        .flatten()
        .map(|(_, name)| *name)
}

/// The kind of a field descriptor, a class the frontend does not model being opaque.
fn field_kind(descriptor: &str) -> Option<Kind> {
    method_kinds(&format!("(){descriptor}")).map(|(_, kind)| kind)
}

/// `checkcast` or `instanceof` to an array type. An array's tag (element + 1) sits where an
/// object's class id has its high half, which is 0. A primitive array and `Object[]` are
/// tested exactly; another array of references does not record its element class, so it
/// reports `UNSUPPORTED`.
fn array_test(
    emitter: &mut Emitter<'_>,
    b: &mut FunctionBuilder<'_>,
    object: Value,
    target: &cafebabe::descriptors::FieldDescriptor<'_>,
    is_cast: bool,
    status: Value,
    result: Kind,
    plain: &Plain,
) -> Result<Value> {
    use cafebabe::descriptors::FieldType;
    let reference_tag = Element::Ref as i64 + 1;
    let exact = match (target.dimensions, &target.field_type) {
        (1, FieldType::Boolean) => Some(Element::Boolean as i64 + 1),
        (1, FieldType::Byte) => Some(Element::Byte as i64 + 1),
        (1, FieldType::Char) => Some(Element::Char as i64 + 1),
        (1, FieldType::Short) => Some(Element::Short as i64 + 1),
        (1, FieldType::Integer) => Some(Element::Int as i64 + 1),
        (1, FieldType::Long) => Some(Element::Long as i64 + 1),
        (1, FieldType::Float) => Some(Element::Float as i64 + 1),
        (1, FieldType::Double) => Some(Element::Double as i64 + 1),
        (1, FieldType::Object(name)) if name.to_string() == "java/lang/Object" => {
            Some(reference_tag)
        }
        // An array of a server class, or of a mod's over one, holds the server's objects, which
        // the module cannot tell apart: as `Object[]`, any array of references fits.
        // shortcut: such a cast never fails; check its elements on the server if a mod relies
        // on that `ClassCastException`.
        (1, FieldType::Object(name)) if plain.host_classes.contains(&name.to_string())
            || plain.hosted.contains(&name.to_string()) =>
        {
            Some(reference_tag)
        }
        _ => None,
    };
    let present = b.create_block();
    let done = b.create_block();
    b.append_block_param(done, if is_cast { types::I64 } else { types::I32 });
    let null_result = if is_cast {
        object
    } else {
        b.ins().iconst(types::I32, 0)
    };
    b.ins()
        .brif(object, present, &[], done, &[null_result.into()]);
    b.switch_to_block(present);
    let tag = b.ins().load(types::I32, MemFlagsData::new(), object, 4);
    // The class ids an element of a `C[]` may have: `C`'s family, when the module knows `C`.
    let family = match (target.dimensions, &target.field_type) {
        (1, FieldType::Object(name)) if name.to_string() != "java/lang/Object" => {
            Some(plain.family(&name.to_string())).filter(|family| !family.is_empty())
        }
        _ => None,
    };
    if let Some(family) = family {
        // A typed array of a class in the family fits; another typed array or a primitive one
        // does not; whether one whose elements' type the module does not know is a `C[]` is refused.
        let typed = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, tag, TYPED_BASE);
        let typed_block = b.create_block();
        let untyped_block = b.create_block();
        b.ins().brif(typed, typed_block, &[], untyped_block, &[]);
        b.switch_to_block(untyped_block);
        let reference = b.ins().icmp_imm_s(IntCC::Equal, tag, reference_tag);
        let opaque = b.ins().icmp_imm_s(IntCC::Equal, tag, OPAQUE_TAG);
        // The server's array, whose elements only the server can tell, or one of the module's own
        // made without its type (`toArray(new C[0])` through a model).
        // shortcut: its cast never fails, as a host class's above.
        let unknown = b.ins().bor(reference, opaque);
        let primitive = b.create_block();
        if is_cast {
            b.ins().brif(unknown, done, &[object.into()], primitive, &[]);
        } else {
            let refused = b.create_block();
            b.ins().brif(unknown, refused, &[], primitive, &[]);
            b.switch_to_block(refused);
            refuse(b, status, result);
            let unknown_result = b.ins().iconst(types::I32, 0);
            b.ins().jump(done, &[unknown_result.into()]);
        }
        b.switch_to_block(primitive);
        if is_cast {
            emitter.cast_failed(b, object)?;
            throw(b, status, result, CLASS_CAST);
        } else {
            let no = b.ins().iconst(types::I32, 0);
            b.ins().jump(done, &[no.into()]);
        }
        b.switch_to_block(typed_block);
        let class = b.ins().iadd_imm_s(tag, -TYPED_BASE);
        let member = emitter.member(b, class, &family)?;
        let fitting = b.create_block();
        let wrong = b.create_block();
        b.ins().brif(member, fitting, &[], wrong, &[]);
        b.switch_to_block(wrong);
        if is_cast {
            emitter.cast_failed(b, object)?;
            throw(b, status, result, CLASS_CAST);
        } else {
            let no = b.ins().iconst(types::I32, 0);
            b.ins().jump(done, &[no.into()]);
        }
        b.switch_to_block(fitting);
        let fit_result = if is_cast { object } else { b.ins().iconst(types::I32, 1) };
        b.ins().jump(done, &[fit_result.into()]);
        b.switch_to_block(done);
        return Ok(b.block_params(done)[0]);
    }
    let expected = exact.unwrap_or(reference_tag);
    let mut fits = b.ins().icmp_imm_s(IntCC::Equal, tag, expected);
    if expected == reference_tag {
        // An array of a class the frontend does not model is an array of references too, and
        // so is a typed one.
        let opaque = b.ins().icmp_imm_s(IntCC::Equal, tag, OPAQUE_TAG);
        fits = b.ins().bor(fits, opaque);
        let typed = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, tag, TYPED_BASE);
        fits = b.ins().bor(fits, typed);
    }
    let fitting = b.create_block();
    let wrong = b.create_block();
    b.ins().brif(fits, fitting, &[], wrong, &[]);
    b.switch_to_block(wrong);
    if is_cast {
        emitter.cast_failed(b, object)?;
        throw(b, status, result, CLASS_CAST);
    } else {
        let no = b.ins().iconst(types::I32, 0);
        b.ins().jump(done, &[no.into()]);
    }
    b.switch_to_block(fitting);
    if exact.is_none() {
        refuse(b, status, result);
    }
    let fit_result = if is_cast {
        object
    } else {
        b.ins().iconst(types::I32, 1)
    };
    b.ins().jump(done, &[fit_result.into()]);
    b.switch_to_block(done);
    Ok(b.block_params(done)[0])
}

/// The kind of a constant the module cannot make, which reports `UNSUPPORTED`.
fn unmade_constant(loadable: &Loadable<'_>) -> Option<Kind> {
    match loadable {
        Loadable::ClassInfo(_)
        | Loadable::MethodHandle(_)
        | Loadable::MethodType(_)
        | Loadable::LiteralConstant(LiteralConstant::StringBytes(_)) => Some(Kind::Ref),
        Loadable::Dynamic(constant) => field_kind(&constant.name_and_type.descriptor),
        Loadable::LiteralConstant(_) => None,
    }
}

/// Whether a `checkcast` or `instanceof` can test its type: one the frontend models.
fn testable(name: &str, plain: &Plain) -> bool {
    plain.is_reference(name) && !plain.foreign.contains(name)
}

fn propagate(builder: &mut FunctionBuilder<'_>, status: Value, result: Kind) {
    let thrown = builder
        .ins()
        .load(types::I32, MemFlagsData::new(), status, 0);
    let leave = builder.create_block();
    let next = builder.create_block();
    builder.ins().brif(thrown, leave, &[], next, &[]);
    builder.switch_to_block(leave);
    exceptions::unwind(builder, result);
    builder.switch_to_block(next);
}

/// The initialization before `new` or a static call. A class whose `<clinit>` reports
/// `UNSUPPORTED` stays refused, but the object or the call goes on: its value does not depend
/// on that initialization, and every static field of the class still checks it and reports.
fn initialize_for_use(
    builder: &mut FunctionBuilder<'_>,
    initializer: Option<cranelift_codegen::ir::FuncRef>,
    status: Value,
    result: Kind,
) {
    let Some(initializer) = initializer else {
        return;
    };
    builder.ins().call(initializer, &[status]);
    let failed = builder
        .ins()
        .load(types::I32, MemFlagsData::new(), status, 0);
    let low = builder.ins().band_imm_u(failed, 0xff);
    let refused = builder
        .ins()
        .icmp_imm_s(IntCC::Equal, low, exceptions::UNSUPPORTED);
    let zero = builder.ins().iconst(types::I32, 0);
    let kept = builder.ins().select(refused, zero, failed);
    builder.ins().store(MemFlagsData::new(), kept, status, 0);
    let propagate = builder.create_block();
    let done = builder.create_block();
    builder.ins().brif(kept, propagate, &[], done, &[]);
    builder.switch_to_block(propagate);
    exceptions::unwind(builder, result);
    builder.switch_to_block(done);
}

fn ensure_initialized(
    builder: &mut FunctionBuilder<'_>,
    initializer: Option<cranelift_codegen::ir::FuncRef>,
    status: Value,
    result: Kind,
) {
    let Some(initializer) = initializer else {
        return;
    };
    builder.ins().call(initializer, &[status]);
    let failed = builder
        .ins()
        .load(types::I32, MemFlagsData::new(), status, 0);
    let propagate = builder.create_block();
    let done = builder.create_block();
    builder.ins().brif(failed, propagate, &[], done, &[]);
    builder.switch_to_block(propagate);
    exceptions::unwind(builder, result);
    builder.switch_to_block(done);
}

/// A read of a field stored once by its class's `<clinit>`: when that initialization was
/// refused after the store, the value is Java's and the read goes on.
fn read_after_refusal(
    builder: &mut FunctionBuilder<'_>,
    initializer: Option<cranelift_codegen::ir::FuncRef>,
    status: Value,
    result: Kind,
    address: Value,
) {
    let Some(initializer) = initializer else {
        return;
    };
    builder.ins().call(initializer, &[status]);
    let failed = builder
        .ins()
        .load(types::I32, MemFlagsData::new(), status, 0);
    let low = builder.ins().band_imm_u(failed, 0xff);
    let refused = builder
        .ins()
        .icmp_imm_s(IntCC::Equal, low, exceptions::UNSUPPORTED);
    let stored = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), address, 8);
    let stored = builder.ins().icmp_imm_s(IntCC::NotEqual, stored, 0);
    let usable = builder.ins().band(refused, stored);
    let zero = builder.ins().iconst(types::I32, 0);
    let kept = builder.ins().select(usable, zero, failed);
    builder.ins().store(MemFlagsData::new(), kept, status, 0);
    let propagate = builder.create_block();
    let done = builder.create_block();
    builder.ins().brif(kept, propagate, &[], done, &[]);
    builder.switch_to_block(propagate);
    exceptions::unwind(builder, result);
    builder.switch_to_block(done);
}

impl Emitter<'_> {
    /// Defines a generated function: its machine code is made with its batch's.
    fn define(&mut self, id: FuncId, context: cranelift_codegen::Context) -> Result<()> {
        self.pending.push((id, context));
        if self.pending.len() >= PENDING_FUNCTIONS {
            self.flush()?;
        }
        Ok(())
    }

    /// Compiles the pending functions on every core and defines them in the order they were
    /// generated, so the object is the one a single thread writes.
    fn flush(&mut self) -> Result<()> {
        /// Cranelift recurses over large functions deeper than a thread's default stack.
        const STACK: usize = 64 << 20;
        let mut pending: Vec<_> = std::mem::take(&mut self.pending)
            .into_iter()
            .map(|(id, context)| std::sync::Mutex::new((id, context, None)))
            .collect();
        let isa = self.module.isa();
        let next = std::sync::atomic::AtomicUsize::new(0);
        let threads = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(pending.len());
        std::thread::scope(|scope| -> std::io::Result<()> {
            for _ in 0..threads {
                std::thread::Builder::new()
                    .name("pumpkin-aot".to_owned())
                    .stack_size(STACK)
                    .spawn_scoped(scope, || {
                        while let Some(function) =
                            pending.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                        {
                            let mut function = function
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            let failure = function
                                .1
                                .compile(isa, &mut Default::default())
                                .err()
                                .map(|error| match error.inner {
                                    cranelift_codegen::CodegenError::Verifier(errors) => errors.to_string(),
                                    other => other.to_string(),
                                });
                            function.2 = failure;
                        }
                    })?;
            }
            Ok(())
        })?;
        for function in &mut pending {
            let (id, context, failure) = function
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(failure) = failure.take() {
                return Err(failure.into());
            }
            let buffer = &context.compiled_code().ok_or("función sin compilar")?.buffer;
            let relocations: Vec<_> = buffer
                .relocs()
                .iter()
                .map(|relocation| {
                    cranelift_module::ModuleReloc::from_mach_reloc(relocation, &context.func, *id)
                })
                .collect();
            self.module.define_function_bytes(
                *id,
                u64::from(buffer.min_alignment),
                buffer.data(),
                &relocations,
            )?;
        }
        Ok(())
    }
}

fn java_signature(module: &ObjectModule, parameters: &[Kind], result: Kind) -> Signature {
    let mut signature = module.make_signature();
    signature
        .params
        .extend(parameters.iter().map(|kind| AbiParam::new(kind.ty())));
    // The exception status, then the arena (`[next, end]`) the method allocates objects in.
    let pointer = module.target_config().pointer_type();
    signature
        .params
        .extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
    if result != Kind::Void {
        signature.returns.push(AbiParam::new(result.ty()));
    }
    signature
}

pub(super) fn zero(builder: &mut FunctionBuilder<'_>, kind: Kind) -> Value {
    match kind {
        Kind::Int => builder.ins().iconst(types::I32, 0),
        Kind::Long => builder.ins().iconst(types::I64, 0),
        Kind::Float => builder.ins().f32const(Ieee32::with_bits(0)),
        Kind::Double => builder.ins().f64const(Ieee64::with_bits(0)),
        Kind::Ref | Kind::Void => builder.ins().iconst(types::I64, 0),
    }
}

/// Returns the zero of the method's type, or nothing from a `void` method.
fn return_zero(builder: &mut FunctionBuilder<'_>, result: Kind) {
    if result == Kind::Void {
        builder.ins().return_(&[]);
    } else {
        let value = zero(builder, result);
        builder.ins().return_(&[value]);
    }
}

/// A reference stored into an object outside the current arena: an object of the permanent
/// arena (reached from a static field) may not come to point at a call's objects, which go
/// when the call returns, so that store reports `UNSUPPORTED`. A call's objects lie in the
/// `ARENA_BYTES` before its `end`; a `<clinit>` runs in the permanent arena, whose header is
/// `permanent`, and builds its objects freely.
fn write_barrier(
    builder: &mut FunctionBuilder<'_>,
    arena: Value,
    permanent: Value,
    status: Value,
    result: Kind,
    object: Value,
    site: Option<(Value, i64)>,
) {
    let end = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, 8);
    let start = builder.ins().iadd_imm_s(end, -ARENA_BYTES);
    let above = builder
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, object, start);
    let below = builder.ins().icmp(IntCC::UnsignedLessThan, object, end);
    let inside = builder.ins().band(above, below);
    let initializing = builder.ins().icmp(IntCC::Equal, arena, permanent);
    let refuse = builder.create_block();
    let fine = builder.create_block();
    let temporary = builder.create_block();
    let tracked = builder.create_block();
    builder.ins().brif(initializing, tracked, &[], temporary, &[]);
    builder.switch_to_block(temporary);
    builder.ins().brif(inside, fine, &[], refuse, &[]);
    // In the permanent arena with a mark, a store into an object from before the mark may keep
    // what the call made: the run's end looks there.
    builder.switch_to_block(tracked);
    let mark = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, PERMANENT_MARK);
    let next = builder.ins().load(types::I64, MemFlagsData::new(), arena, 0);
    let after_mark = builder
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, object, mark);
    let before_next = builder.ins().icmp(IntCC::UnsignedLessThan, object, next);
    let young = builder.ins().band(after_mark, before_next);
    let untracked = builder.ins().icmp_imm_s(IntCC::Equal, mark, 0);
    let fine_here = builder.ins().bor(young, untracked);
    let escape = builder.create_block();
    builder.ins().brif(fine_here, fine, &[], escape, &[]);
    builder.switch_to_block(escape);
    note_store(builder, arena, object);
    builder.ins().jump(fine, &[]);
    builder.switch_to_block(refuse);
    if let Some((address, code)) = site {
        let code = builder.ins().iconst(types::I64, code);
        builder.ins().store(MemFlagsData::new(), code, address, 0);
    }
    throw(builder, status, result, exceptions::UNSUPPORTED);
    builder.switch_to_block(fine);
}

/// Tells the permanent arena's run of a store (`stored` in `general_runtime.c`).
fn note_store(builder: &mut FunctionBuilder<'_>, arena: Value, word: Value) {
    let mut signature = Signature::new(builder.func.signature.call_conv);
    signature.params.extend([AbiParam::new(types::I64); 2]);
    let signature = builder.import_signature(signature);
    let note = builder.ins().load(types::I64, MemFlagsData::new(), arena, PERMANENT_STORED);
    builder.ins().call_indirect(signature, note, &[arena, word]);
}

/// A reference stored into a static field: one of the call's objects would be gone when the
/// call returns, so it reports `UNSUPPORTED`; `null`, a permanent object, a literal or a
/// server object stays. A `<clinit>` runs in the permanent arena and stores freely.
fn static_store_barrier(
    builder: &mut FunctionBuilder<'_>,
    arena: Value,
    permanent: Value,
    status: Value,
    result: Kind,
    value: Value,
    site: Option<(Value, i64)>,
) {
    let end = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, 8);
    let start = builder.ins().iadd_imm_s(end, -ARENA_BYTES);
    let above = builder
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, value, start);
    let below = builder.ins().icmp(IntCC::UnsignedLessThan, value, end);
    let inside = builder.ins().band(above, below);
    let initializing = builder.ins().icmp(IntCC::Equal, arena, permanent);
    let refuse_block = builder.create_block();
    let next = builder.create_block();
    let temporary = builder.create_block();
    let tracked = builder.create_block();
    builder.ins().brif(initializing, tracked, &[], temporary, &[]);
    builder.switch_to_block(temporary);
    builder.ins().brif(inside, refuse_block, &[], next, &[]);
    // In the permanent arena with a mark, a static keeps what it is given.
    builder.switch_to_block(tracked);
    let mark = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, PERMANENT_MARK);
    let tracking = builder.ins().icmp_imm_s(IntCC::NotEqual, mark, 0);
    let stored = builder.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
    let escapes = builder.ins().band(tracking, stored);
    let escape = builder.create_block();
    builder.ins().brif(escapes, escape, &[], next, &[]);
    builder.switch_to_block(escape);
    let value = builder.ins().bor_imm_s(value, 1);
    note_store(builder, arena, value);
    builder.ins().jump(next, &[]);
    builder.switch_to_block(refuse_block);
    if let Some((address, code)) = site {
        let code = builder.ins().iconst(types::I64, code);
        builder.ins().store(MemFlagsData::new(), code, address, 0);
    }
    throw(builder, status, result, exceptions::UNSUPPORTED);
    builder.switch_to_block(next);
}

/// Sets the exception status and returns.
#[track_caller]
fn throw(builder: &mut FunctionBuilder<'_>, status: Value, result: Kind, code: i64) {
    let code = if code == exceptions::UNSUPPORTED {
        unsupported_code()
    } else {
        code
    };
    let code = builder.ins().iconst(types::I32, code);
    builder.ins().store(MemFlagsData::new(), code, status, 0);
    exceptions::unwind(builder, result);
}

/// Bump-allocates `size` zeroed bytes, rounded up to 8, in the call's arena.
fn allocate(
    builder: &mut FunctionBuilder<'_>,
    arena: Value,
    status: Value,
    result: Kind,
    size: Value,
) -> Value {
    let padded = builder.ins().iadd_imm_s(size, 7);
    let size = builder.ins().band_imm_s(padded, -8);
    let next = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, 0);
    let end = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, 8);
    let after = builder.ins().iadd(next, size);
    let full = builder.ins().icmp(IntCC::UnsignedGreaterThan, after, end);
    let full_block = builder.create_block();
    let more = builder.create_block();
    let none = builder.create_block();
    let fits = builder.create_block();
    let taken = builder.create_block();
    let object = builder.append_block_param(taken, types::I64);
    for cold in [full_block, more, none] {
        builder.set_cold_block(cold);
    }
    builder.ins().brif(full, full_block, &[], fits, &[]);
    // The permanent arena has other blocks.
    builder.switch_to_block(full_block);
    let refill = builder
        .ins()
        .load(types::I64, MemFlagsData::new(), arena, ARENA_REFILL);
    builder.ins().brif(refill, more, &[], none, &[]);
    builder.switch_to_block(more);
    let mut signature = Signature::new(builder.func.signature.call_conv);
    signature.params.extend([AbiParam::new(types::I64); 2]);
    signature.returns.push(AbiParam::new(types::I64));
    let signature = builder.import_signature(signature);
    let call = builder.ins().call_indirect(signature, refill, &[arena, size]);
    let found = builder.inst_results(call)[0];
    builder.ins().brif(found, taken, &[found.into()], none, &[]);
    builder.switch_to_block(none);
    throw(builder, status, result, ARENA_FULL);
    builder.switch_to_block(fits);
    builder.ins().store(MemFlagsData::new(), after, arena, 0);
    builder.ins().jump(taken, &[next.into()]);
    builder.switch_to_block(taken);
    object
}

/// Java's array bounds check: the element's address for a valid `index`.
fn element_address(
    builder: &mut FunctionBuilder<'_>,
    status: Value,
    result: Kind,
    array: Value,
    index: Value,
    element: Element,
) -> Value {
    let length = builder
        .ins()
        .load(types::I32, MemFlagsData::new(), array, 0);
    let outside = builder
        .ins()
        .icmp(IntCC::UnsignedGreaterThanOrEqual, index, length);
    let outside_block = builder.create_block();
    let inside = builder.create_block();
    builder.ins().brif(outside, outside_block, &[], inside, &[]);
    builder.switch_to_block(outside_block);
    throw(builder, status, result, ARRAY_INDEX);
    builder.switch_to_block(inside);
    let index = builder.ins().uextend(types::I64, index);
    let offset = builder.ins().imul_imm_s(index, element.size());
    builder.ins().iadd(array, offset)
}

/// Java's implicit null check before a field access or an instance call.
fn null_check(builder: &mut FunctionBuilder<'_>, status: Value, result: Kind, object: Value) {
    let present = builder.create_block();
    let null = builder.create_block();
    builder.ins().brif(object, present, &[], null, &[]);
    builder.switch_to_block(null);
    throw(builder, status, result, NULL_POINTER);
    builder.switch_to_block(present);
}

/// Java `idiv`/`irem` and their long forms: a zero divisor throws, `MIN / -1` wraps.
fn divide(
    builder: &mut FunctionBuilder<'_>,
    status: Value,
    result: Kind,
    a: Value,
    b: Value,
    remainder: bool,
) -> Value {
    let ty = builder.func.dfg.value_type(a);
    let zero_block = builder.create_block();
    let nonzero = builder.create_block();
    let minus_one = builder.create_block();
    let general = builder.create_block();
    let done = builder.create_block();
    builder.append_block_param(done, ty);
    builder.ins().brif(b, nonzero, &[], zero_block, &[]);
    builder.switch_to_block(zero_block);
    throw(builder, status, result, ARITHMETIC);
    builder.switch_to_block(nonzero);
    let is_minus_one = builder.ins().icmp_imm_s(IntCC::Equal, b, -1);
    builder
        .ins()
        .brif(is_minus_one, minus_one, &[], general, &[]);
    builder.switch_to_block(minus_one);
    let special = if remainder {
        builder.ins().iconst(ty, 0)
    } else {
        builder.ins().ineg(a)
    };
    builder.ins().jump(done, &[special.into()]);
    builder.switch_to_block(general);
    let value = if remainder {
        builder.ins().srem(a, b)
    } else {
        builder.ins().sdiv(a, b)
    };
    builder.ins().jump(done, &[value.into()]);
    builder.switch_to_block(done);
    builder.block_params(done)[0]
}

/// Java `Math.floorDiv` / `floorMod` on top of `divide`.
fn floor_divide(
    builder: &mut FunctionBuilder<'_>,
    status: Value,
    result: Kind,
    a: Value,
    b: Value,
    modulo: bool,
) -> Value {
    let quotient = divide(builder, status, result, a, b, false);
    let product = builder.ins().imul(quotient, b);
    let inexact = builder.ins().icmp(IntCC::NotEqual, product, a);
    let signs = builder.ins().bxor(a, b);
    let negative = builder.ins().icmp_imm_s(IntCC::SignedLessThan, signs, 0);
    let adjust = builder.ins().band(inexact, negative);
    let ty = builder.func.dfg.value_type(a);
    let one = builder.ins().iconst(ty, 1);
    let lowered = builder.ins().isub(quotient, one);
    let floor = builder.ins().select(adjust, lowered, quotient);
    if modulo {
        let product = builder.ins().imul(floor, b);
        builder.ins().isub(a, product)
    } else {
        floor
    }
}

fn compare_three_way(builder: &mut FunctionBuilder<'_>, less: Value, greater: Value) -> Value {
    let one = builder.ins().iconst(types::I32, 1);
    let minus_one = builder.ins().iconst(types::I32, -1);
    let zero = builder.ins().iconst(types::I32, 0);
    let below = builder.ins().select(less, minus_one, zero);
    builder.ins().select(greater, one, below)
}

impl Emitter<'_> {
    /// A lambda's interface method: the captured values, then its arguments, to the target.
    fn lambda(
        &mut self,
        lambda: &Lambda,
        id: FuncId,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
        plain: &Plain,
    ) -> Result<()> {
        let (parameters, result) = (&ids[&lambda.method].1, ids[&lambda.method].2);
        // A target of `java.lang` (`Integer::sum`) is lowered in place; any other is compiled.
        let library =
            library::library_key(&lambda.target).filter(|_| !ids.contains_key(&lambda.target));
        let (target, target_result) = match library {
            Some(call) => (None, call.signature().1),
            None if lambda.construct.is_some() => (Some(ids[&lambda.target].0), Kind::Ref),
            None => {
                let (target, _, target_result) = &ids[&lambda.target];
                (Some(*target), *target_result)
            }
        };
        let initializer = lambda.construct.as_ref().and_then(|class| {
            self.initializers
                .get(class)
                .or_else(|| self.refusals.get(class))
                .copied()
        });
        let mut context = self.module.make_context();
        context.func.signature = java_signature(self.module, parameters, result);
        context.func.name = UserFuncName::user(0, id.as_u32());
        let target =
            target.map(|target| self.module.declare_func_in_func(target, &mut context.func));
        let initializer = initializer.map(|initializer| {
            self.module
                .declare_func_in_func(initializer, &mut context.func)
        });
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let (this, rest) = params.split_first().ok_or("lambda sin receptor")?;
        let (arguments, tail) = rest.split_at(lambda.parameters.len());
        let (status, arena) = (tail[0], tail[1]);
        let mut values: Vec<Value> = lambda
            .captured
            .iter()
            .enumerate()
            .map(|(index, kind)| {
                let offset = OBJECT_HEADER + 8 * index as i32;
                b.ins().load(kind.ty(), MemFlagsData::new(), *this, offset)
            })
            .collect();
        for (&argument, unbox) in arguments.iter().zip(&lambda.unbox) {
            let Some(kind) = unbox else {
                values.push(argument);
                continue;
            };
            // Unboxing null is a `NullPointerException`; another class a `ClassCastException`.
            null_check(&mut b, status, result, argument);
            let class = b.ins().load(types::I64, MemFlagsData::new(), argument, 0);
            let other = b
                .ins()
                .icmp_imm_s(IntCC::NotEqual, class, self.box_ids[kind]);
            let wrong = b.create_block();
            let right = b.create_block();
            b.ins().brif(other, wrong, &[], right, &[]);
            b.switch_to_block(wrong);
            self.cast_failed(&mut b, argument)?;
            throw(&mut b, status, result, CLASS_CAST);
            b.switch_to_block(right);
            values.push(b.ins().load(
                kind.kind().ty(),
                MemFlagsData::new(),
                argument,
                OBJECT_HEADER,
            ));
        }
        if lambda.instance {
            null_check(&mut b, status, result, values[0]);
        }
        // `new`, as the bytecode would: initialize, allocate, then `<init>`.
        let made = match &lambda.construct {
            Some(class) => {
                initialize_for_use(&mut b, initializer, status, result);
                let size = b
                    .ins()
                    .iconst(types::I64, i64::from(plain.classes[class].size));
                let object = allocate(&mut b, arena, status, result, size);
                let id = b.ins().iconst(types::I64, plain.ids[class]);
                b.ins().store(MemFlagsData::new(), id, object, 0);
                values.insert(0, object);
                Some(object)
            }
            None => None,
        };
        let returned = match (target, library) {
            (Some(target), _) => {
                values.extend([status, arena]);
                let call = b.ins().call(target, &values);
                match made {
                    Some(object) => vec![object],
                    None => b.inst_results(call).to_vec(),
                }
            }
            (None, Some(call)) => vec![self.library_call(&mut b, call, &values, status, result)?],
            (None, None) => return Err("destino de lambda".into()),
        };
        if result == Kind::Void || target_result == Kind::Void {
            b.ins().return_(&[]);
        } else if let Some(kind) = lambda.rebox {
            // The target's status is the call's: box only a value it returned.
            let thrown = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
            let leave = b.create_block();
            let boxed = b.create_block();
            b.ins().brif(thrown, leave, &[], boxed, &[]);
            b.switch_to_block(leave);
            return_zero(&mut b, result);
            b.switch_to_block(boxed);
            let mut stack = vec![returned[0]];
            self.box_call(
                &mut b,
                boxes::BoxCall::ValueOf(kind),
                &mut stack,
                status,
                arena,
                result,
            )?;
            b.ins().return_(&[stack[0]]);
        } else {
            b.ins().return_(&returned);
        }
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(())
    }

    /// A call through a collection interface that classes of the JAR implement too: the
    /// modelled JDK classes run `model`, any other receiver its class's own method.
    #[expect(clippy::too_many_arguments)]
    fn split_interface_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        opcode: &Opcode<'_>,
        member: &MemberRef<'_>,
        (plain, ids): (&Plain, &CompiledIds),
        stack: &mut Vec<Value>,
        (status, arena, result): (Value, Value, Kind),
        model: impl FnOnce(&mut Self, &mut FunctionBuilder<'_>, &mut Vec<Value>) -> Result<()>,
    ) -> Result<()> {
        // A server object iterates on the server.
        if let Some(&slot) = matches!(opcode, Opcode::Invokeinterface(..))
            .then(|| plain.host_slots.get(&member_key(member)))
            .flatten()
        {
            let (parameters, returned) =
                method_kinds(&member.name_and_type.descriptor).ok_or("tipos de la llamada")?;
            let receiver_at = stack.len() - parameters.len() - 1;
            let receiver = stack[receiver_at];
            null_check(b, status, result, receiver);
            let class = b.ins().load(types::I64, MemFlagsData::new(), receiver, 0);
            let is_host = b
                .ins()
                .icmp_imm_s(IntCC::Equal, class, plain.ids[host::FOREIGN]);
            let host_block = b.create_block();
            let other = b.create_block();
            let joined = b.create_block();
            let value =
                (returned != Kind::Void).then(|| b.append_block_param(joined, returned.ty()));
            b.ins().brif(is_host, host_block, &[], other, &[]);
            b.switch_to_block(host_block);
            let mut own = stack.clone();
            let (arguments, wire) =
                host::wires(&member.name_and_type.descriptor, plain.wire_types())
                    .ok_or("tipos del servidor")?;
            self.host_call(
                b, slot, &arguments, wire, true, &mut own, status, arena, result,
            )?;
            let found: Vec<_> = (returned != Kind::Void)
                .then(|| own.pop().map(Into::into))
                .flatten()
                .into_iter()
                .collect();
            b.ins().jump(joined, &found);
            b.switch_to_block(other);
            let mut rest = stack.clone();
            self.split_modelled(
                b,
                opcode,
                member,
                (plain, ids),
                &mut rest,
                (status, arena, result),
                model,
            )?;
            let found: Vec<_> = (returned != Kind::Void)
                .then(|| rest.pop().map(Into::into))
                .flatten()
                .into_iter()
                .collect();
            b.ins().jump(joined, &found);
            b.switch_to_block(joined);
            stack.truncate(receiver_at);
            stack.extend(value);
            return Ok(());
        }
        self.split_modelled(
            b,
            opcode,
            member,
            (plain, ids),
            stack,
            (status, arena, result),
            model,
        )
    }

    #[expect(clippy::too_many_arguments)]
    fn split_modelled(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        opcode: &Opcode<'_>,
        member: &MemberRef<'_>,
        (plain, ids): (&Plain, &CompiledIds),
        stack: &mut Vec<Value>,
        (status, arena, result): (Value, Value, Kind),
        model: impl FnOnce(&mut Self, &mut FunctionBuilder<'_>, &mut Vec<Value>) -> Result<()>,
    ) -> Result<()> {
        if !matches!(opcode, Opcode::Invokeinterface(..))
            || !collections::foreign_implementors(plain, &member.class_name)
        {
            return model(self, b, stack);
        }
        let (parameters, returned) =
            method_kinds(&member.name_and_type.descriptor).ok_or("tipos de la llamada")?;
        let receiver_at = stack.len() - parameters.len() - 1;
        let receiver = stack[receiver_at];
        null_check(b, status, result, receiver);
        let class = b.ins().load(types::I64, MemFlagsData::new(), receiver, 0);
        let family: Vec<i64> = plain.ids.iter().filter(|(name, _)| collections::modelled(name)).map(|(_, &id)| id).collect();
        let modelled = self.member(b, class, &family)?;
        let model_block = b.create_block();
        let foreign_block = b.create_block();
        let joined = b.create_block();
        let value = (returned != Kind::Void).then(|| b.append_block_param(joined, returned.ty()));
        b.ins().brif(modelled, model_block, &[], foreign_block, &[]);
        b.switch_to_block(model_block);
        let mut own = stack.clone();
        model(self, b, &mut own)?;
        let found: Vec<_> = (returned != Kind::Void)
            .then(|| own.pop().map(Into::into))
            .flatten()
            .into_iter()
            .collect();
        b.ins().jump(joined, &found);
        b.switch_to_block(foreign_block);
        let helper =
            self.typed_interface_helper(plain, ids, &member_key(member), &parameters, returned)?;
        let helper = self.module.declare_func_in_func(helper, b.func);
        let mut arguments = stack[receiver_at..].to_vec();
        arguments.extend([status, arena]);
        let call = b.ins().call(helper, &arguments);
        let results: Vec<_> = b
            .inst_results(call)
            .iter()
            .map(|&value| value.into())
            .collect();
        b.ins().jump(joined, &results);
        b.switch_to_block(joined);
        propagate(b, status, result);
        stack.truncate(receiver_at);
        stack.extend(value);
        Ok(())
    }

    /// `id` calls `body` one level deeper; past `MAX_DEPTH` levels it reports `UNSUPPORTED`
    /// instead of risking the native stack.
    // One count for the module, which one thread runs at a time: a thread that gives the module
    // to another (`general_runtime::yield_to_others`) keeps its count aside meanwhile.
    fn depth_guard(
        &mut self,
        id: FuncId,
        body: FuncId,
        parameters: &[Kind],
        result: Kind,
        depth: cranelift_module::DataId,
    ) -> Result<()> {
        let mut context = self.module.make_context();
        context.func.signature = java_signature(self.module, parameters, result);
        context.func.name = UserFuncName::user(0, id.as_u32());
        let body = self.module.declare_func_in_func(body, &mut context.func);
        let depth = self.module.declare_data_in_func(depth, &mut context.func);
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let status = params[params.len() - 2];
        let address = b.ins().symbol_value(types::I64, depth);
        let level = b.ins().load(types::I64, MemFlagsData::new(), address, 0);
        let deeper = b.ins().iadd_imm_s(level, 1);
        let too_deep = b
            .ins()
            .icmp_imm_s(IntCC::SignedGreaterThan, deeper, MAX_DEPTH);
        let refuse = b.create_block();
        let run = b.create_block();
        b.ins().brif(too_deep, refuse, &[], run, &[]);
        b.switch_to_block(refuse);
        let code = b.ins().iconst(types::I32, unsupported_code());
        self.mark_unsupported(&mut b, -200002)?;
        b.ins().store(MemFlagsData::new(), code, status, 0);
        if result == Kind::Void {
            b.ins().return_(&[]);
        } else {
            let zero = zero(&mut b, result);
            b.ins().return_(&[zero]);
        }
        b.switch_to_block(run);
        b.ins().store(MemFlagsData::new(), deeper, address, 0);
        let call = b.ins().call(body, &params);
        let results = b.inst_results(call).to_vec();
        b.ins().store(MemFlagsData::new(), level, address, 0);
        b.ins().return_(&results);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(())
    }

    /// Starts `Classes.isInstance` at the test of the class it was given (`mixins::class_casts`
    /// makes one per class literal), instead of at the first of thousands.
    fn jump_to_class_test(
        b: &mut FunctionBuilder<'_>,
        code: &[(usize, Opcode<'_>)],
        plain: &Plain,
        blocks: &BTreeMap<usize, Block>,
        class: Value,
    ) {
        let mut switch = cranelift_frontend::Switch::new();
        for (index, (_, opcode)) in code.iter().enumerate().skip(1) {
            if let Opcode::LdcW(Loadable::ClassInfo(name)) = opcode
                && objects::class_literal(name, plain)
                && let Some(&test) = blocks.get(&(index - 1))
            {
                switch.set_entry(plain.ids[name.as_ref()] as u128, test);
            }
        }
        let known = b.create_block();
        b.ins().brif(class, known, &[], blocks[&0], &[]);
        b.switch_to_block(known);
        // A `Class` object keeps its class's id after its header.
        let id = b.ins().load(types::I64, MemFlagsData::new(), class, OBJECT_HEADER);
        switch.emit(b, id, blocks[&0]);
    }

    #[expect(clippy::too_many_lines)]
    fn method(
        &mut self,
        candidate: &Candidate<'_, '_>,
        stacks: &BTreeMap<usize, Vec<Kind>>,
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
        plain: &Plain,
        statics: &Statics,
        id: FuncId,
    ) -> Result<()> {
        let mut context = self.module.make_context();
        context.func.signature =
            java_signature(self.module, &candidate.parameters, candidate.result);
        context.func.name = UserFuncName::user(0, id.as_u32());
        let fmod = self
            .module
            .declare_func_in_func(self.fmod, &mut context.func);
        let fmodf = self
            .module
            .declare_func_in_func(self.fmodf, &mut context.func);
        // Static data and the initialization of other classes, declared before building.
        let mut static_refs = HashMap::new();
        let mut initializer_refs = HashMap::new();
        for (_, opcode) in candidate.code {
            let class = match opcode {
                Opcode::Getstatic(member) | Opcode::Putstatic(member) => {
                    let Some(field) = statics.resolve(member).or_else(|| statics.opaque_field(member)) else {
                        continue;
                    };
                    let owner = field.0.clone();
                    if let Some(&data) = self.statics.get(&field) {
                        static_refs.entry(field).or_insert_with(|| {
                            self.module.declare_data_in_func(data, &mut context.func)
                        });
                    }
                    owner
                }
                Opcode::Invokestatic(member)
                    if math_call(member).is_none()
                        && library::library_call(member).is_none()
                        && boxes::box_call(member, false).is_none()
                        && strings::static_call(member).is_none()
                        && objects::objects_call(member).is_none()
                        && collections::list_factory(member).is_none() =>
                {
                    member.class_name.to_string()
                }
                Opcode::New(name) => name.to_string(),
                _ => continue,
            };
            // The method's own class too, for its static fields: a refused initialization
            // reports there. Its other uses need none, as Java ran it before the call.
            let own_static = class == candidate.class
                && matches!(opcode, Opcode::Getstatic(_) | Opcode::Putstatic(_));
            if (class != candidate.class || own_static)
                && let Some(&initializer) = self
                    .initializers
                    .get(&class)
                    .or_else(|| self.refusals.get(&class))
            {
                initializer_refs.entry(class).or_insert_with(|| {
                    self.module
                        .declare_func_in_func(initializer, &mut context.func)
                });
            }
        }
        let mut references = HashMap::new();
        // `calls` also lists every override a call through `Object` could reach, compiled or
        // not; only the compiled ones are called directly, the dispatch function does the rest.
        for callee in calls(candidate, plain) {
            let Some(&(callee_id, ..)) = ids.get(&callee) else {
                continue;
            };
            references.insert(
                callee,
                self.module
                    .declare_func_in_func(callee_id, &mut context.func),
            );
        }
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let code = candidate.code;
        let blocks: BTreeMap<usize, Block> = stacks
            .iter()
            .map(|(&index, stack)| {
                let block = b.create_block();
                for kind in stack {
                    b.append_block_param(block, kind.ty());
                }
                (index, block)
            })
            .collect();
        // One variable per local slot and type; the verifier defines a slot before each use.
        let mut variables: HashMap<(u16, Kind), Variable> = HashMap::new();
        let mut variable = |b: &mut FunctionBuilder<'_>, slot: u16, kind: Kind| {
            *variables
                .entry((slot, kind))
                .or_insert_with(|| b.declare_var(kind.ty()))
        };
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let status = params[candidate.parameters.len()];
        let arena = params[candidate.parameters.len() + 1];
        // A `synchronized` method holds its monitor until it returns. A throw out of it leaves
        // the count up, which only keeps the module from being given away until the server's
        // next outer call resets it.
        let synchronized = candidate.method.access_flags.contains(MethodAccessFlags::SYNCHRONIZED);
        if synchronized {
            self.monitors(&mut b, 1)?;
        }
        let mut used: BTreeSet<(u16, Kind)> = BTreeSet::new();
        for (_, opcode) in code {
            match opcode {
                Opcode::Iload(slot) | Opcode::Istore(slot) | Opcode::Iinc(slot, _) => {
                    used.insert((*slot, Kind::Int));
                }
                Opcode::Lload(slot) | Opcode::Lstore(slot) => {
                    used.insert((*slot, Kind::Long));
                }
                Opcode::Fload(slot) | Opcode::Fstore(slot) => {
                    used.insert((*slot, Kind::Float));
                }
                Opcode::Dload(slot) | Opcode::Dstore(slot) => {
                    used.insert((*slot, Kind::Double));
                }
                Opcode::Aload(slot) | Opcode::Astore(slot) => {
                    used.insert((*slot, Kind::Ref));
                }
                _ => {}
            }
        }
        for &(slot, kind) in &used {
            if slot >= candidate.max_locals {
                return Err("local fuera de max_locals".into());
            }
            let var = variable(&mut b, slot, kind);
            let value = zero(&mut b, kind);
            b.def_var(var, value);
        }
        let mut slot = 0u16;
        for (&kind, &value) in candidate.parameters.iter().zip(&params) {
            let var = variable(&mut b, slot, kind);
            b.def_var(var, value);
            slot += if kind.wide() { 2 } else { 1 };
        }
        // With handlers, every throw jumps to one unwind block, which reads the instruction
        // index the code keeps in `at`.
        let at = (!candidate.handlers.is_empty()).then(|| {
            let at = b.declare_var(types::I32);
            let none = b.ins().iconst(types::I32, -1);
            b.def_var(at, none);
            at
        });
        let unwind_block = at.map(|_| b.create_block());
        let _unwinding = exceptions::Unwinding::to(unwind_block);
        if candidate.class == "pumpkin/library/Classes" && candidate.method.name == "isInstance" {
            Self::jump_to_class_test(&mut b, code, plain, &blocks, params[0]);
        } else {
            b.ins().jump(blocks[&0], &[]);
        }

        let mut stack: Vec<Value> = Vec::new();
        let mut reachable = false;
        for (index, (_, opcode)) in code.iter().enumerate() {
            if let Some(&block) = blocks.get(&index) {
                if reachable {
                    let args: Vec<_> = stack.iter().map(|&value| value.into()).collect();
                    b.ins().jump(block, &args);
                }
                b.switch_to_block(block);
                stack = b.block_params(block).to_vec();
                reachable = true;
            }
            if !reachable {
                continue;
            }
            if let Some(at) = at {
                let value = if candidate
                    .handlers
                    .iter()
                    .any(|handler| (handler.start..handler.end).contains(&index))
                {
                    index as i64
                } else {
                    -1
                };
                let here = b.ins().iconst(types::I32, value);
                b.def_var(at, here);
            }
            let pop = |stack: &mut Vec<Value>| stack.pop().ok_or("pila vacía");
            macro_rules! binary {
                ($op:ident) => {{
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    let value = b.ins().$op(left, right);
                    stack.push(value);
                }};
            }
            macro_rules! unary {
                ($op:ident $(, $ty:expr)?) => {{
                    let value = pop(&mut stack)?;
                    let value = b.ins().$op($($ty,)? value);
                    stack.push(value);
                }};
            }
            let branch = |b: &mut FunctionBuilder<'_>,
                          stack: &mut Vec<Value>,
                          condition: Value,
                          delta: i32|
             -> Result<()> {
                let target = target_index(code, index, delta).ok_or("salto inválido")?;
                let next = blocks
                    .get(&(index + 1))
                    .copied()
                    .ok_or("falta el bloque siguiente")?;
                let args: Vec<_> = stack.iter().map(|&value| value.into()).collect();
                b.ins().brif(condition, blocks[&target], &args, next, &args);
                Ok(())
            };
            match opcode {
                opcode
                    if host::host_key(opcode, plain)
                        .is_some_and(|(key, _)| plain.host_slots.contains_key(&key)) =>
                {
                    let (key, op) = host::host_key(opcode, plain).expect("clave del servidor");
                    let slot = plain.host_slots[&key];
                    if std::env::var("PUMPKIN_AOT_TRACE").is_ok_and(|value| value == "dispatch") {
                        eprintln!("HOSTCALL {}.{}{} -> {}.{}{}", candidate.class, candidate.method.name, candidate.method.descriptor, key.0, key.1, key.2);
                    }
                    let (arguments, returned) =
                        host::wires(&key.2, plain.wire_types()).ok_or("tipos del servidor")?;
                    match op {
                        host::HostOp::Call | host::HostOp::Static => {
                            self.host_call(
                                &mut b,
                                slot,
                                &arguments,
                                returned,
                                op == host::HostOp::Call,
                                &mut stack,
                                status,
                                arena,
                                candidate.result,
                            )?;
                            // The server's constructor made the object both copies of `new` stand for.
                            if op == host::HostOp::Static
                                && matches!(opcode, Opcode::Invokespecial(_))
                            {
                                let made = pop(&mut stack)?;
                                pop(&mut stack)?;
                                pop(&mut stack)?;
                                stack.push(made);
                            }
                        }
                        host::HostOp::Instanceof | host::HostOp::Checkcast => {
                            let foreign = plain.ids.get(host::FOREIGN).copied().unwrap_or(-1);
                            let local: Vec<i64> = plain
                                .family(&key.0)
                                .into_iter()
                                .filter(|&id| id != foreign)
                                .collect();
                            if op == host::HostOp::Checkcast
                                && std::env::var_os("PUMPKIN_AOT_TRACE_CASTS").is_some()
                            {
                                self.mark_refusal(&mut b, &candidate, opcode)?;
                            }
                            self.host_instanceof(
                                &mut b,
                                slot,
                                op == host::HostOp::Checkcast,
                                &mut stack,
                                status,
                                arena,
                                candidate.result,
                                (&local, foreign),
                            )?;
                        }
                    }
                }
                Opcode::IconstM1
                | Opcode::Iconst0
                | Opcode::Iconst1
                | Opcode::Iconst2
                | Opcode::Iconst3
                | Opcode::Iconst4
                | Opcode::Iconst5
                | Opcode::Bipush(_)
                | Opcode::Sipush(_) => {
                    let literal = super::integer::int_literal(opcode).ok_or("constante")?;
                    stack.push(b.ins().iconst(types::I32, i64::from(literal)));
                }
                Opcode::Lconst0 => stack.push(b.ins().iconst(types::I64, 0)),
                Opcode::Lconst1 => stack.push(b.ins().iconst(types::I64, 1)),
                Opcode::Fconst0 => stack.push(b.ins().f32const(0.0)),
                Opcode::Fconst1 => stack.push(b.ins().f32const(1.0)),
                Opcode::Fconst2 => stack.push(b.ins().f32const(2.0)),
                Opcode::Dconst0 => stack.push(b.ins().f64const(0.0)),
                Opcode::Dconst1 => stack.push(b.ins().f64const(1.0)),
                Opcode::Ldc(Loadable::ClassInfo(name))
                | Opcode::LdcW(Loadable::ClassInfo(name))
                    if objects::class_literal(name, plain) =>
                {
                    let id = plain.ids[name.as_ref()];
                    let value = self.class_literal(&mut b, id)?;
                    stack.push(value);
                }
                // In `Classes.isInstance`, a class with no `Class` object here is no `type` it
                // can be given: its comparison is with `null`, which never matches.
                Opcode::Ldc(Loadable::ClassInfo(_)) | Opcode::LdcW(Loadable::ClassInfo(_))
                    if candidate.class == "pumpkin/library/Classes" =>
                {
                    stack.push(b.ins().iconst(types::I64, 0));
                }
                Opcode::Ldc(Loadable::LiteralConstant(literal))
                | Opcode::LdcW(Loadable::LiteralConstant(literal))
                | Opcode::Ldc2W(Loadable::LiteralConstant(literal)) => stack.push(match literal {
                    LiteralConstant::Integer(value) => {
                        b.ins().iconst(types::I32, i64::from(*value))
                    }
                    LiteralConstant::Long(value) => b.ins().iconst(types::I64, *value),
                    LiteralConstant::Float(value) => {
                        b.ins().f32const(Ieee32::with_bits(value.to_bits()))
                    }
                    LiteralConstant::Double(value) => {
                        b.ins().f64const(Ieee64::with_bits(value.to_bits()))
                    }
                    LiteralConstant::String(text) => {
                        let units: Vec<u16> = text.encode_utf16().collect();
                        self.literal(&mut b, &units)?
                    }
                    _ => return Err("constante".into()),
                }),
                Opcode::Ldc(loadable) | Opcode::LdcW(loadable) | Opcode::Ldc2W(loadable) => {
                    let kind = unmade_constant(loadable).ok_or("constante")?;
                    self.mark_refusal(&mut b, &candidate, opcode)?;
                    refuse(&mut b, status, candidate.result);
                    stack.push(zero(&mut b, kind));
                }
                Opcode::Iload(slot)
                | Opcode::Lload(slot)
                | Opcode::Fload(slot)
                | Opcode::Dload(slot) => {
                    let kind = match opcode {
                        Opcode::Iload(_) => Kind::Int,
                        Opcode::Lload(_) => Kind::Long,
                        Opcode::Fload(_) => Kind::Float,
                        _ => Kind::Double,
                    };
                    let var = variable(&mut b, *slot, kind);
                    stack.push(b.use_var(var));
                }
                Opcode::Istore(slot)
                | Opcode::Lstore(slot)
                | Opcode::Fstore(slot)
                | Opcode::Dstore(slot) => {
                    let kind = match opcode {
                        Opcode::Istore(_) => Kind::Int,
                        Opcode::Lstore(_) => Kind::Long,
                        Opcode::Fstore(_) => Kind::Float,
                        _ => Kind::Double,
                    };
                    let value = pop(&mut stack)?;
                    let var = variable(&mut b, *slot, kind);
                    b.def_var(var, value);
                }
                Opcode::Iinc(slot, delta) => {
                    let var = variable(&mut b, *slot, Kind::Int);
                    let value = b.use_var(var);
                    let value = b.ins().iadd_imm_s(value, i64::from(*delta));
                    b.def_var(var, value);
                }
                Opcode::Iadd | Opcode::Ladd => binary!(iadd),
                Opcode::Isub | Opcode::Lsub => binary!(isub),
                Opcode::Imul | Opcode::Lmul => binary!(imul),
                Opcode::Iand | Opcode::Land => binary!(band),
                Opcode::Ior | Opcode::Lor => binary!(bor),
                Opcode::Ixor | Opcode::Lxor => binary!(bxor),
                // Cranelift masks the shift count by the width, as Java does.
                Opcode::Ishl | Opcode::Lshl => binary!(ishl),
                Opcode::Ishr | Opcode::Lshr => binary!(sshr),
                Opcode::Iushr | Opcode::Lushr => binary!(ushr),
                Opcode::Fadd | Opcode::Dadd => binary!(fadd),
                Opcode::Fsub | Opcode::Dsub => binary!(fsub),
                Opcode::Fmul | Opcode::Dmul => binary!(fmul),
                Opcode::Fdiv | Opcode::Ddiv => binary!(fdiv),
                Opcode::Idiv | Opcode::Ldiv | Opcode::Irem | Opcode::Lrem => {
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    let remainder = matches!(opcode, Opcode::Irem | Opcode::Lrem);
                    stack.push(divide(
                        &mut b,
                        status,
                        candidate.result,
                        left,
                        right,
                        remainder,
                    ));
                }
                Opcode::Frem | Opcode::Drem => {
                    // Java `%` on floats is C `fmod`.
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    let callee = if matches!(opcode, Opcode::Frem) {
                        fmodf
                    } else {
                        fmod
                    };
                    let call = b.ins().call(callee, &[left, right]);
                    stack.push(b.inst_results(call)[0]);
                }
                Opcode::Ineg | Opcode::Lneg => unary!(ineg),
                Opcode::Fneg | Opcode::Dneg => unary!(fneg),
                Opcode::I2l => unary!(sextend, types::I64),
                Opcode::L2i => unary!(ireduce, types::I32),
                Opcode::I2f | Opcode::L2f => unary!(fcvt_from_sint, types::F32),
                Opcode::I2d | Opcode::L2d => unary!(fcvt_from_sint, types::F64),
                // Saturating, with NaN to zero, like Java's narrowing conversions.
                Opcode::F2i | Opcode::D2i => unary!(fcvt_to_sint_sat, types::I32),
                Opcode::F2l | Opcode::D2l => unary!(fcvt_to_sint_sat, types::I64),
                Opcode::F2d => unary!(fpromote, types::F64),
                Opcode::D2f => unary!(fdemote, types::F32),
                Opcode::I2b | Opcode::I2s => {
                    let narrow = if matches!(opcode, Opcode::I2b) {
                        types::I8
                    } else {
                        types::I16
                    };
                    let value = pop(&mut stack)?;
                    let value = b.ins().ireduce(narrow, value);
                    stack.push(b.ins().sextend(types::I32, value));
                }
                Opcode::I2c => {
                    let value = pop(&mut stack)?;
                    let value = b.ins().ireduce(types::I16, value);
                    stack.push(b.ins().uextend(types::I32, value));
                }
                Opcode::Lcmp => {
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    let less = b.ins().icmp(IntCC::SignedLessThan, left, right);
                    let greater = b.ins().icmp(IntCC::SignedGreaterThan, left, right);
                    stack.push(compare_three_way(&mut b, less, greater));
                }
                Opcode::Fcmpl | Opcode::Fcmpg | Opcode::Dcmpl | Opcode::Dcmpg => {
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    // A NaN operand gives -1 for the `l` form and 1 for the `g` form.
                    let nan_is_greater = matches!(opcode, Opcode::Fcmpg | Opcode::Dcmpg);
                    let (less, greater) = if nan_is_greater {
                        (
                            b.ins().fcmp(FloatCC::LessThan, left, right),
                            b.ins().fcmp(FloatCC::UnorderedOrGreaterThan, left, right),
                        )
                    } else {
                        (
                            b.ins().fcmp(FloatCC::UnorderedOrLessThan, left, right),
                            b.ins().fcmp(FloatCC::GreaterThan, left, right),
                        )
                    };
                    stack.push(compare_three_way(&mut b, less, greater));
                }
                Opcode::Ifeq(delta)
                | Opcode::Ifne(delta)
                | Opcode::Iflt(delta)
                | Opcode::Ifge(delta)
                | Opcode::Ifgt(delta)
                | Opcode::Ifle(delta) => {
                    let value = pop(&mut stack)?;
                    let cc = match opcode {
                        Opcode::Ifeq(_) => IntCC::Equal,
                        Opcode::Ifne(_) => IntCC::NotEqual,
                        Opcode::Iflt(_) => IntCC::SignedLessThan,
                        Opcode::Ifge(_) => IntCC::SignedGreaterThanOrEqual,
                        Opcode::Ifgt(_) => IntCC::SignedGreaterThan,
                        _ => IntCC::SignedLessThanOrEqual,
                    };
                    let condition = b.ins().icmp_imm_s(cc, value, 0);
                    branch(&mut b, &mut stack, condition, *delta)?;
                    reachable = false;
                }
                Opcode::IfIcmpeq(delta)
                | Opcode::IfIcmpne(delta)
                | Opcode::IfIcmplt(delta)
                | Opcode::IfIcmpge(delta)
                | Opcode::IfIcmpgt(delta)
                | Opcode::IfIcmple(delta) => {
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    let cc = match opcode {
                        Opcode::IfIcmpeq(_) => IntCC::Equal,
                        Opcode::IfIcmpne(_) => IntCC::NotEqual,
                        Opcode::IfIcmplt(_) => IntCC::SignedLessThan,
                        Opcode::IfIcmpge(_) => IntCC::SignedGreaterThanOrEqual,
                        Opcode::IfIcmpgt(_) => IntCC::SignedGreaterThan,
                        _ => IntCC::SignedLessThanOrEqual,
                    };
                    let condition = b.ins().icmp(cc, left, right);
                    branch(&mut b, &mut stack, condition, *delta)?;
                    reachable = false;
                }
                Opcode::Goto(delta) => {
                    let target = target_index(code, index, *delta).ok_or("salto inválido")?;
                    let args: Vec<_> = stack.iter().map(|&value| value.into()).collect();
                    b.ins().jump(blocks[&target], &args);
                    reachable = false;
                }
                Opcode::Tableswitch(_) | Opcode::Lookupswitch(_) => {
                    let selector = pop(&mut stack)?;
                    let args: Vec<_> = stack.iter().map(|&value| value.into()).collect();
                    // `Switch` branches without block arguments: each target gets a block that
                    // forwards the stack.
                    let mut trampolines: BTreeMap<usize, Block> = BTreeMap::new();
                    let mut trampoline = |b: &mut FunctionBuilder<'_>,
                                          delta: i32|
                     -> Result<Block> {
                        let target = target_index(code, index, delta).ok_or("salto inválido")?;
                        Ok(*trampolines
                            .entry(target)
                            .or_insert_with(|| b.create_block()))
                    };
                    let mut switch = cranelift_frontend::Switch::new();
                    let (default, entries): (i32, Vec<(i32, i32)>) = match opcode {
                        Opcode::Tableswitch(table) => (
                            table.default,
                            table
                                .jumps
                                .iter()
                                .enumerate()
                                .map(|(offset, &delta)| {
                                    (table.low.wrapping_add(offset as i32), delta)
                                })
                                .collect(),
                        ),
                        Opcode::Lookupswitch(table) => (table.default, table.match_offsets.clone()),
                        _ => unreachable!(),
                    };
                    for (case, delta) in entries {
                        let block = trampoline(&mut b, delta)?;
                        // Keys are the selector's 32 bits read unsigned, as `Switch` compares them.
                        switch.set_entry(u128::from(case as u32), block);
                    }
                    let otherwise = trampoline(&mut b, default)?;
                    switch.emit(&mut b, selector, otherwise);
                    for (target, block) in trampolines {
                        b.switch_to_block(block);
                        b.ins().jump(blocks[&target], &args);
                    }
                    reachable = false;
                }
                Opcode::Getstatic(member) | Opcode::Putstatic(member)
                    if !matches!(opcode, Opcode::Getstatic(_))
                        || (boxes::constant(member).is_none()
                            && library::locale_constant(member).is_none()
                            && primitive_class(member).is_none()) =>
                {
                    let field = statics.resolve(member);
                    if matches!(opcode, Opcode::Getstatic(_))
                        && let Some((field, value)) = field
                            .as_ref()
                            .and_then(|field| Some((field, self.folded.get(field)?)))
                    {
                        initialize_for_use(
                            &mut b,
                            initializer_refs.get(&field.0).copied(),
                            status,
                            candidate.result,
                        );
                        stack.push(match *value {
                            fold::Folded::Int(value) => {
                                b.ins().iconst(types::I32, i64::from(value))
                            }
                            fold::Folded::Long(value) => b.ins().iconst(types::I64, value),
                            fold::Folded::Float(value) => b.ins().f32const(value),
                            fold::Folded::Double(value) => b.ins().f64const(value),
                        });
                        continue;
                    }
                    let known = field.as_ref().and_then(|field| {
                        let own_refused =
                            field.0 == candidate.class && self.refusals.contains_key(&field.0);
                        statics.fields.get(field).filter(|_| !own_refused)
                    });
                    // A static reference field of the JAR whose type the frontend does not
                    // model: every store to it reports `UNSUPPORTED` and sets its flag, and
                    // nothing else writes the module's statics. Until a store, it holds `null`.
                    if let Some(opaque) = statics
                        .opaque_field(member)
                        .filter(|field| !plain.server_mixins.contains(&field.0))
                        && let Some(&flag) = static_refs.get(&opaque)
                    {
                        let flag = b.ins().symbol_value(types::I64, flag);
                        if matches!(opcode, Opcode::Getstatic(_)) {
                            ensure_initialized(
                                &mut b,
                                initializer_refs.get(&opaque.0).copied(),
                                status,
                                candidate.result,
                            );
                            let stored = b.ins().load(types::I64, MemFlagsData::new(), flag, 0);
                            let refused = b.create_block();
                            let done = b.create_block();
                            b.ins().brif(stored, refused, &[], done, &[]);
                            b.switch_to_block(refused);
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                            refuse(&mut b, status, candidate.result);
                            b.ins().jump(done, &[]);
                            b.switch_to_block(done);
                            stack.push(b.ins().iconst(types::I64, 0));
                        } else {
                            pop(&mut stack)?;
                            let one = b.ins().iconst(types::I64, 1);
                            b.ins().store(MemFlagsData::new(), one, flag, 0);
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                            refuse(&mut b, status, candidate.result);
                        }
                        continue;
                    }
                    let (Some(field), Some(&(kind, narrow))) = (field, known) else {
                        // Unmodelled: as the checker allowed, `UNSUPPORTED`.
                        let kind = field_kind(&member.name_and_type.descriptor).ok_or("campo")?;
                        if matches!(opcode, Opcode::Getstatic(_)) {
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                            refuse(&mut b, status, candidate.result);
                            stack.push(zero(&mut b, kind));
                        } else {
                            pop(&mut stack)?;
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                            refuse(&mut b, status, candidate.result);
                        }
                        continue;
                    };
                    let pointer = config.pointer_type();
                    let address = b.ins().symbol_value(pointer, static_refs[&field]);
                    let early = self.early.contains(&field);
                    if early && matches!(opcode, Opcode::Getstatic(_)) {
                        read_after_refusal(
                            &mut b,
                            initializer_refs.get(&field.0).copied(),
                            status,
                            candidate.result,
                            address,
                        );
                    } else {
                        ensure_initialized(
                            &mut b,
                            initializer_refs.get(&field.0).copied(),
                            status,
                            candidate.result,
                        );
                    }
                    if matches!(opcode, Opcode::Getstatic(_)) {
                        stack.push(b.ins().load(kind.ty(), MemFlagsData::new(), address, 0));
                    } else {
                        let mut value = pop(&mut stack)?;
                        if kind == Kind::Int {
                            value = match narrow {
                                Narrow::None => value,
                                Narrow::Boolean => b.ins().band_imm_s(value, 1),
                                Narrow::Byte => {
                                    let small = b.ins().ireduce(types::I8, value);
                                    b.ins().sextend(types::I32, small)
                                }
                                Narrow::Short => {
                                    let small = b.ins().ireduce(types::I16, value);
                                    b.ins().sextend(types::I32, small)
                                }
                                Narrow::Char => {
                                    let small = b.ins().ireduce(types::I16, value);
                                    b.ins().uextend(types::I32, small)
                                }
                            };
                        }
                        if kind == Kind::Ref {
                            let permanent = self.permanent_arena(&mut b)?;
                            let site = self.barrier_site(&mut b, -100_001)?;
                            static_store_barrier(
                                &mut b,
                                arena,
                                permanent,
                                status,
                                candidate.result,
                                value,
                                site,
                            );
                        }
                        b.ins().store(MemFlagsData::new(), value, address, 0);
                        if early {
                            let one = b.ins().iconst(types::I64, 1);
                            b.ins().store(MemFlagsData::new(), one, address, 8);
                        }
                    }
                }
                Opcode::AconstNull => stack.push(b.ins().iconst(types::I64, 0)),
                // The host calls a module from one thread at a time, as its initialization
                // flags and permanent arena already require, so no other thread can hold a
                // monitor: only `null` is observable. javac pairs every exit with its entry, so
                // `IllegalMonitorStateException` cannot come. The count of monitors held keeps
                // the server from giving the module to another thread inside one.
                Opcode::Monitorenter | Opcode::Monitorexit => {
                    let object = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, object);
                    self.monitors(&mut b, if matches!(opcode, Opcode::Monitorenter) { 1 } else { -1 })?;
                }
                Opcode::Aload(slot) => {
                    let var = variable(&mut b, *slot, Kind::Ref);
                    stack.push(b.use_var(var));
                }
                Opcode::Astore(slot) => {
                    let value = pop(&mut stack)?;
                    let var = variable(&mut b, *slot, Kind::Ref);
                    b.def_var(var, value);
                }
                // The server's constructor makes the object: see `host::host_key`.
                Opcode::New(name)
                    if plain.foreign.contains(name.as_ref())
                        || plain.constructible.contains(name.as_ref()) =>
                {
                    stack.push(b.ins().iconst(types::I64, 0));
                }
                Opcode::New(name) if !plain.concrete.contains(name.as_ref()) => {
                    self.mark_refusal(&mut b, &candidate, opcode)?;
                    refuse(&mut b, status, candidate.result);
                    stack.push(b.ins().iconst(types::I64, 0));
                }
                Opcode::New(name) => {
                    // On request, a call that ends in an exception names where it was made.
                    if std::env::var_os("PUMPKIN_AOT_TRACE_CASTS").is_some()
                        && !candidate.class.ends_with("Exception")
                        && plain.is_a(name.as_ref(), "java/lang/Throwable")
                    {
                        self.mark_refusal(&mut b, &candidate, opcode)?;
                    }
                    initialize_for_use(
                        &mut b,
                        initializer_refs
                            .get(name.as_ref())
                            .filter(|_| name.as_ref() != candidate.class)
                            .copied(),
                        status,
                        candidate.result,
                    );
                    let size = i64::from(plain.classes[&name.to_string()].size);
                    let size = b.ins().iconst(types::I64, size);
                    let object = allocate(&mut b, arena, status, candidate.result, size);
                    let id = b.ins().iconst(types::I64, plain.ids[name.as_ref()]);
                    b.ins().store(MemFlagsData::new(), id, object, 0);
                    stack.push(object);
                }
                Opcode::Invokedynamic(call)
                    if plain.concats.contains_key(&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )) =>
                {
                    let pieces = &plain.concats[&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )];
                    self.concat(&mut b, pieces, &mut stack, status, arena, candidate.result)?;
                }
                Opcode::Invokedynamic(call)
                    if plain.records.contains_key(&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )) =>
                {
                    let site = &plain.records[&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )];
                    self.record_call(
                        &mut b,
                        site,
                        plain,
                        &mut stack,
                        status,
                        arena,
                        candidate.result,
                    )?;
                }
                Opcode::Invokedynamic(call)
                    if !plain.lambdas.contains_key(&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )) =>
                {
                    let (captured, returned) =
                        method_kinds(&call.name_and_type.descriptor).ok_or("invokedynamic")?;
                    stack.truncate(stack.len() - captured.len());
                    self.mark_refusal(&mut b, &candidate, opcode)?;
                    refuse(&mut b, status, candidate.result);
                    if returned != Kind::Void {
                        stack.push(zero(&mut b, returned));
                    }
                }
                Opcode::Invokedynamic(call) => {
                    let lambda = &plain.lambdas[&(
                        candidate.class.clone(),
                        call.attr_index,
                        call.name_and_type.descriptor.to_string(),
                    )];
                    let layout = &plain.classes[&lambda.class];
                    let size = b.ins().iconst(types::I64, i64::from(layout.size));
                    let object = allocate(&mut b, arena, status, candidate.result, size);
                    let id = b.ins().iconst(types::I64, plain.ids[&lambda.class]);
                    b.ins().store(MemFlagsData::new(), id, object, 0);
                    let captured = stack.split_off(stack.len() - lambda.captured.len());
                    for (index, value) in captured.into_iter().enumerate() {
                        let offset = OBJECT_HEADER + 8 * index as i32;
                        b.ins().store(MemFlagsData::new(), value, object, offset);
                    }
                    stack.push(object);
                }
                // A class of the JAR that nothing can make: no object is one, so `instanceof`
                // is false and `checkcast` lets only `null` pass, as in Java.
                Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                | Opcode::Instanceof(ObjectArrayType::BinaryName(name))
                    if plain.no_instances(name.as_ref()) =>
                {
                    let object = pop(&mut stack)?;
                    if matches!(opcode, Opcode::Checkcast(_)) {
                        let present = b.create_block();
                        let done = b.create_block();
                        b.ins().brif(object, present, &[], done, &[]);
                        b.switch_to_block(present);
                        throw(&mut b, status, candidate.result, CLASS_CAST);
                        b.switch_to_block(done);
                        stack.push(object);
                    } else {
                        stack.push(b.ins().iconst(types::I32, 0));
                    }
                }
                // A type the frontend does not model: `null` passes or is not an instance, as
                // in Java; any object reports `UNSUPPORTED`.
                Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                | Opcode::Instanceof(ObjectArrayType::BinaryName(name))
                    if !testable(name, plain) =>
                {
                    let object = pop(&mut stack)?;
                    let present = b.create_block();
                    let done = b.create_block();
                    b.ins().brif(object, present, &[], done, &[]);
                    b.switch_to_block(present);
                    self.mark_refusal(&mut b, &candidate, opcode)?;
                    refuse(&mut b, status, candidate.result);
                    b.ins().jump(done, &[]);
                    b.switch_to_block(done);
                    stack.push(if matches!(opcode, Opcode::Checkcast(_)) {
                        object
                    } else {
                        b.ins().iconst(types::I32, 0)
                    });
                }
                Opcode::Checkcast(ObjectArrayType::BinaryName(name))
                | Opcode::Instanceof(ObjectArrayType::BinaryName(name)) => {
                    let object = pop(&mut stack)?;
                    let is_cast = matches!(opcode, Opcode::Checkcast(_));
                    let present = b.create_block();
                    let done = b.create_block();
                    b.append_block_param(done, if is_cast { types::I64 } else { types::I32 });
                    let null_result = if is_cast {
                        object
                    } else {
                        b.ins().iconst(types::I32, 0)
                    };
                    b.ins()
                        .brif(object, present, &[], done, &[null_result.into()]);
                    b.switch_to_block(present);
                    let id = b.ins().load(types::I64, MemFlagsData::new(), object, 0);
                    // Every object is an `Object`; arrays have no class id, so they match no class.
                    let member = if name == "java/lang/Object" {
                        b.ins().iconst(types::I8, 1)
                    } else {
                        self.member(&mut b, id, &plain.family(name))?
                    };
                    // When the JAR is Minecraft itself, a server object may implement one of its
                    // interfaces, which the module cannot tell: the test is refused. A mod's own
                    // interfaces are not the server's.
                    if !host::against_minecraft(&plain.host_classes)
                        && plain.interfaces.contains(name.as_ref())
                        && let Some(&foreign) = plain.ids.get(host::FOREIGN)
                    {
                        let unknown = b.ins().icmp_imm_s(IntCC::Equal, id, foreign);
                        let refused = b.create_block();
                        let known = b.create_block();
                        b.ins().brif(unknown, refused, &[], known, &[]);
                        b.switch_to_block(refused);
                        self.mark_refusal(&mut b, &candidate, opcode)?;
                        refuse(&mut b, status, candidate.result);
                        b.ins().jump(known, &[]);
                        b.switch_to_block(known);
                    }
                    if is_cast {
                        let ok = b.create_block();
                        let fail = b.create_block();
                        b.ins().brif(member, ok, &[], fail, &[]);
                        b.switch_to_block(fail);
                        if std::env::var_os("PUMPKIN_AOT_TRACE_CASTS").is_some() {
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                        }
                        self.cast_failed(&mut b, object)?;
                        throw(&mut b, status, candidate.result, CLASS_CAST);
                        b.switch_to_block(ok);
                        b.ins().jump(done, &[object.into()]);
                    } else {
                        let value = b.ins().uextend(types::I32, member);
                        b.ins().jump(done, &[value.into()]);
                    }
                    b.switch_to_block(done);
                    stack.push(b.block_params(done)[0]);
                }
                Opcode::Newarray(_) | Opcode::Anewarray(_) => {
                    use cafebabe::bytecode::PrimitiveArrayType as Primitive;
                    let element = match opcode {
                        Opcode::Newarray(Primitive::Boolean) => Element::Boolean,
                        Opcode::Newarray(Primitive::Byte) => Element::Byte,
                        Opcode::Newarray(Primitive::Char) => Element::Char,
                        Opcode::Newarray(Primitive::Short) => Element::Short,
                        Opcode::Newarray(Primitive::Int) => Element::Int,
                        Opcode::Newarray(Primitive::Long) => Element::Long,
                        Opcode::Newarray(Primitive::Float) => Element::Float,
                        Opcode::Newarray(Primitive::Double) => Element::Double,
                        _ => Element::Ref,
                    };
                    let count = pop(&mut stack)?;
                    let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, count, 0);
                    let negative_block = b.create_block();
                    let sized = b.create_block();
                    b.ins().brif(negative, negative_block, &[], sized, &[]);
                    b.switch_to_block(negative_block);
                    throw(&mut b, status, candidate.result, NEGATIVE_ARRAY_SIZE);
                    b.switch_to_block(sized);
                    let wide = b.ins().sextend(types::I64, count);
                    let bytes = b.ins().imul_imm_s(wide, element.size());
                    let total = b.ins().iadd_imm_s(bytes, i64::from(ARRAY_HEADER));
                    let array = allocate(&mut b, arena, status, candidate.result, total);
                    b.ins().store(MemFlagsData::new(), count, array, 0);
                    let opaque = matches!(opcode, Opcode::Anewarray(element)
                        if !array_element_plain(element, plain));
                    let typed = match opcode {
                        Opcode::Anewarray(ObjectArrayType::BinaryName(name)) => {
                            plain.ids.get(name.as_ref()).copied()
                        }
                        _ => None,
                    };
                    let tag = b.ins().iconst(
                        types::I32,
                        if opaque {
                            OPAQUE_TAG
                        } else if let Some(id) = typed {
                            TYPED_BASE + id
                        } else {
                            element as i64 + 1
                        },
                    );
                    b.ins().store(MemFlagsData::new(), tag, array, 4);
                    stack.push(array);
                }
                Opcode::Arraylength => {
                    let array = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, array);
                    stack.push(b.ins().load(types::I32, MemFlagsData::new(), array, 0));
                }
                // A word-by-word copy in the call's arena: arrays are allocated in whole words.
                Opcode::Invokestatic(member) if is_copy_of(member) => {
                    let length = pop(&mut stack)?;
                    let array = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, array);
                    let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, length, 0);
                    let negative_block = b.create_block();
                    let sized = b.create_block();
                    b.ins().brif(negative, negative_block, &[], sized, &[]);
                    b.switch_to_block(negative_block);
                    throw(&mut b, status, candidate.result, NEGATIVE_ARRAY_SIZE);
                    b.switch_to_block(sized);
                    let wide = b.ins().sextend(types::I64, length);
                    let bytes = b.ins().ishl_imm_u(wide, 3);
                    let total = b.ins().iadd_imm_s(bytes, i64::from(ARRAY_HEADER));
                    let copy = allocate(&mut b, arena, status, candidate.result, total);
                    let tag = b.ins().load(types::I32, MemFlagsData::new(), array, 4);
                    b.ins().store(MemFlagsData::new(), length, copy, 0);
                    b.ins().store(MemFlagsData::new(), tag, copy, 4);
                    // The original's elements up to the shorter length, then `null`.
                    let count = b.ins().load(types::I32, MemFlagsData::new(), array, 0);
                    let count = b.ins().sextend(types::I64, count);
                    let shorter = b.ins().icmp(IntCC::SignedLessThan, count, wide);
                    let kept = b.ins().select(shorter, count, wide);
                    let head = b.create_block();
                    b.append_block_param(head, types::I64);
                    let body = b.create_block();
                    let exit = b.create_block();
                    let zero = b.ins().iconst(types::I64, 0);
                    b.ins().jump(head, &[zero.into()]);
                    b.switch_to_block(head);
                    let at = b.block_params(head)[0];
                    let more = b.ins().icmp(IntCC::SignedLessThan, at, wide);
                    b.ins().brif(more, body, &[], exit, &[]);
                    b.switch_to_block(body);
                    let offset = b.ins().ishl_imm_u(at, 3);
                    let inside = b.ins().icmp(IntCC::SignedLessThan, at, kept);
                    let read = b.create_block();
                    let write = b.create_block();
                    b.append_block_param(write, types::I64);
                    let null = b.ins().iconst(types::I64, 0);
                    b.ins().brif(inside, read, &[], write, &[null.into()]);
                    b.switch_to_block(read);
                    let from = b.ins().iadd(array, offset);
                    let word = b.ins().load(types::I64, MemFlagsData::new(), from, ARRAY_HEADER);
                    b.ins().jump(write, &[word.into()]);
                    b.switch_to_block(write);
                    let word = b.block_params(write)[0];
                    let to = b.ins().iadd(copy, offset);
                    b.ins().store(MemFlagsData::new(), word, to, ARRAY_HEADER);
                    let next = b.ins().iadd_imm_s(at, 1);
                    b.ins().jump(head, &[next.into()]);
                    b.switch_to_block(exit);
                    stack.push(copy);
                }
                Opcode::Invokevirtual(member) if array_clone(member).is_some() => {
                    let element = array_clone(member).ok_or("clon")?;
                    let array = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, array);
                    let count = b.ins().load(types::I32, MemFlagsData::new(), array, 0);
                    let wide = b.ins().sextend(types::I64, count);
                    let bytes = b.ins().imul_imm_s(wide, element.size());
                    let total = b.ins().iadd_imm_s(bytes, i64::from(ARRAY_HEADER));
                    let copy = allocate(&mut b, arena, status, candidate.result, total);
                    let rounded = b.ins().iadd_imm_s(total, 7);
                    let words = b.ins().ushr_imm_u(rounded, 3);
                    let head = b.create_block();
                    b.append_block_param(head, types::I64);
                    let body = b.create_block();
                    let exit = b.create_block();
                    let zero = b.ins().iconst(types::I64, 0);
                    b.ins().jump(head, &[zero.into()]);
                    b.switch_to_block(head);
                    let at = b.block_params(head)[0];
                    let more = b.ins().icmp(IntCC::UnsignedLessThan, at, words);
                    b.ins().brif(more, body, &[], exit, &[]);
                    b.switch_to_block(body);
                    let offset = b.ins().ishl_imm_u(at, 3);
                    let from = b.ins().iadd(array, offset);
                    let to = b.ins().iadd(copy, offset);
                    let word = b.ins().load(types::I64, MemFlagsData::new(), from, 0);
                    b.ins().store(MemFlagsData::new(), word, to, 0);
                    let next = b.ins().iadd_imm_s(at, 1);
                    b.ins().jump(head, &[next.into()]);
                    b.switch_to_block(exit);
                    stack.push(copy);
                }
                // Right after the `clone()` of the same type, inside one block: it cannot fail.
                Opcode::Checkcast(ObjectArrayType::ArrayType(_))
                    if index > 0
                        && !blocks.contains_key(&index)
                        && casts_clone(&code[index - 1].1, opcode) => {}
                Opcode::Checkcast(ObjectArrayType::ArrayType(target))
                | Opcode::Instanceof(ObjectArrayType::ArrayType(target)) => {
                    let object = pop(&mut stack)?;
                    let value = array_test(
                        self,
                        &mut b,
                        object,
                        target,
                        matches!(opcode, Opcode::Checkcast(_)),
                        status,
                        candidate.result,
                        plain,
                    )?;
                    stack.push(value);
                }
                Opcode::Iaload
                | Opcode::Baload
                | Opcode::Caload
                | Opcode::Saload
                | Opcode::Laload
                | Opcode::Faload
                | Opcode::Daload
                | Opcode::Aaload => {
                    let (element, kind) = array_access(opcode);
                    let index = pop(&mut stack)?;
                    let array = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, array);
                    let address =
                        element_address(&mut b, status, candidate.result, array, index, element);
                    let flags = MemFlagsData::new();
                    stack.push(match element {
                        Element::Byte | Element::Boolean => {
                            b.ins().sload8(types::I32, flags, address, ARRAY_HEADER)
                        }
                        Element::Char => b.ins().uload16(types::I32, flags, address, ARRAY_HEADER),
                        Element::Short => b.ins().sload16(types::I32, flags, address, ARRAY_HEADER),
                        _ => b.ins().load(kind.ty(), flags, address, ARRAY_HEADER),
                    });
                }
                Opcode::Iastore
                | Opcode::Bastore
                | Opcode::Castore
                | Opcode::Sastore
                | Opcode::Lastore
                | Opcode::Fastore
                | Opcode::Dastore
                | Opcode::Aastore => {
                    // shortcut: `aastore` skips Java's `ArrayStoreException` check; only plain
                    // objects and arrays exist and javac stores matching types. Check it once
                    // arrays of interfaces or superclasses are compiled.
                    let (element, _) = array_access(opcode);
                    let value = pop(&mut stack)?;
                    let index = pop(&mut stack)?;
                    let array = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, array);
                    if matches!(element, Element::Ref) {
                        let permanent = self.permanent_arena(&mut b)?;
                        let site = self.barrier_site(&mut b, -100_002)?;
                        write_barrier(&mut b, arena, permanent, status, candidate.result, array, site);
                    }
                    let address =
                        element_address(&mut b, status, candidate.result, array, index, element);
                    if matches!(element, Element::Ref) {
                        // An array of a type the frontend does not model holds only `null`:
                        // any object would be Java's `ArrayStoreException`.
                        let tag = b.ins().load(types::I32, MemFlagsData::new(), array, 4);
                        let opaque = b.ins().icmp_imm_s(IntCC::Equal, tag, OPAQUE_TAG);
                        let present = b.ins().icmp_imm_s(IntCC::NotEqual, value, 0);
                        let wrong = b.ins().band(opaque, present);
                        let refuse_block = b.create_block();
                        let fine = b.create_block();
                        b.ins().brif(wrong, refuse_block, &[], fine, &[]);
                        b.switch_to_block(refuse_block);
                        throw(&mut b, status, candidate.result, exceptions::UNSUPPORTED);
                        b.switch_to_block(fine);
                    }
                    let flags = MemFlagsData::new();
                    match element {
                        Element::Byte => {
                            // `bastore` keeps only the low bit in a boolean array.
                            let tag = b.ins().load(types::I32, flags, array, 4);
                            let boolean =
                                b.ins()
                                    .icmp_imm_s(IntCC::Equal, tag, Element::Boolean as i64 + 1);
                            let bit = b.ins().band_imm_s(value, 1);
                            let value = b.ins().select(boolean, bit, value);
                            b.ins().istore8(flags, value, address, ARRAY_HEADER);
                        }
                        Element::Char | Element::Short => {
                            b.ins().istore16(flags, value, address, ARRAY_HEADER);
                        }
                        _ => {
                            b.ins().store(flags, value, address, ARRAY_HEADER);
                        }
                    }
                }
                Opcode::Getfield(member) | Opcode::Putfield(member)
                    if field_of(plain, member).is_none() =>
                {
                    let kind = field_kind(&member.name_and_type.descriptor).ok_or("campo")?;
                    if matches!(opcode, Opcode::Putfield(_)) {
                        pop(&mut stack)?;
                    }
                    let object = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, object);
                    self.mark_refusal(&mut b, &candidate, opcode)?;
                    refuse(&mut b, status, candidate.result);
                    if matches!(opcode, Opcode::Getfield(_)) {
                        stack.push(zero(&mut b, kind));
                    }
                }
                // A field of an entity that may be the server's.
                Opcode::Getfield(member) | Opcode::Putfield(member)
                    if let Some((slot, wires, wire)) = host::shared_field(opcode, plain) =>
                {
                    let &(kind, _, offset) = field_of(plain, member).ok_or("campo")?;
                    let value = matches!(opcode, Opcode::Putfield(_)).then(|| pop(&mut stack)).transpose()?;
                    let object = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, object);
                    let (server, module, merged) = (b.create_block(), b.create_block(), b.create_block());
                    let id = b.ins().load(types::I64, MemFlagsData::new(), object, 0);
                    let is_server = b.ins().icmp_imm_s(IntCC::Equal, id, plain.ids[host::FOREIGN]);
                    b.ins().brif(is_server, server, &[], module, &[]);
                    b.switch_to_block(server);
                    let values: Vec<Value> = value.into_iter().collect();
                    let word = self.host_word(&mut b, slot, object, &wires, &values, status, arena)?;
                    propagate(&mut b, status, candidate.result);
                    let read: Vec<_> = host::unwire(&mut b, wire, word).into_iter().map(Into::into).collect();
                    b.ins().jump(merged, &read);
                    b.switch_to_block(module);
                    if let Some(value) = value {
                        self.put_field(&mut b, member, plain, (object, value), (status, arena, candidate.result))?;
                        b.ins().jump(merged, &[]);
                    } else {
                        b.append_block_param(merged, kind.ty());
                        let own = b.ins().load(kind.ty(), MemFlagsData::new(), object, offset);
                        b.ins().jump(merged, &[own.into()]);
                    }
                    b.switch_to_block(merged);
                    stack.extend(b.block_params(merged).first().copied());
                }
                Opcode::Getfield(member) => {
                    let &(kind, _, offset) = field_of(plain, member).ok_or("campo")?;
                    let object = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, object);
                    stack.push(b.ins().load(kind.ty(), MemFlagsData::new(), object, offset));
                }
                Opcode::Putfield(member) => {
                    let value = pop(&mut stack)?;
                    let object = pop(&mut stack)?;
                    null_check(&mut b, status, candidate.result, object);
                    self.put_field(&mut b, member, plain, (object, value), (status, arena, candidate.result))?;
                }
                Opcode::Ifnull(delta) | Opcode::Ifnonnull(delta) => {
                    let value = pop(&mut stack)?;
                    let cc = if matches!(opcode, Opcode::Ifnull(_)) {
                        IntCC::Equal
                    } else {
                        IntCC::NotEqual
                    };
                    let condition = b.ins().icmp_imm_s(cc, value, 0);
                    branch(&mut b, &mut stack, condition, *delta)?;
                    reachable = false;
                }
                Opcode::IfAcmpeq(delta) | Opcode::IfAcmpne(delta) => {
                    let right = pop(&mut stack)?;
                    let left = pop(&mut stack)?;
                    let cc = if matches!(opcode, Opcode::IfAcmpeq(_)) {
                        IntCC::Equal
                    } else {
                        IntCC::NotEqual
                    };
                    let condition = b.ins().icmp(cc, left, right);
                    branch(&mut b, &mut stack, condition, *delta)?;
                    reachable = false;
                }
                Opcode::Areturn => {
                    let value = pop(&mut stack)?;
                    if synchronized {
                        self.monitors(&mut b, -1)?;
                    }
                    b.ins().return_(&[value]);
                    reachable = false;
                }
                Opcode::Athrow => {
                    let object = pop(&mut stack)?;
                    exceptions::athrow(&mut b, object, status, arena, candidate.result);
                    reachable = false;
                }
                Opcode::Return => {
                    if synchronized {
                        self.monitors(&mut b, -1)?;
                    }
                    b.ins().return_(&[]);
                    reachable = false;
                }
                Opcode::Invokespecial(member) if is_object_init(member) => {
                    pop(&mut stack)?;
                }
                Opcode::Invokespecial(member)
                | Opcode::Invokevirtual(member)
                | Opcode::Invokeinterface(member, _)
                    if maps::map_call(member, via(opcode), plain).is_some() =>
                {
                    let call = maps::map_call(member, via(opcode), plain).expect("llamada");
                    self.split_interface_call(
                        &mut b,
                        opcode,
                        member,
                        (plain, ids),
                        &mut stack,
                        (status, arena, candidate.result),
                        |emitter, b, stack| {
                            emitter.map_call(b, call, stack, status, arena, candidate.result)
                        },
                    )?;
                }
                Opcode::Invokespecial(member)
                | Opcode::Invokevirtual(member)
                | Opcode::Invokeinterface(member, _)
                    if collections::collection_call(member, via(opcode), plain).is_some() =>
                {
                    let call =
                        collections::collection_call(member, via(opcode), plain).expect("llamada");
                    let shared = matches!(opcode, Opcode::Invokeinterface(..))
                        && collections::shared(member);
                    self.split_interface_call(
                        &mut b,
                        opcode,
                        member,
                        (plain, ids),
                        &mut stack,
                        (status, arena, candidate.result),
                        |emitter, b, stack| {
                            emitter.collection_call(
                                b,
                                call,
                                shared,
                                stack,
                                status,
                                arena,
                                candidate.result,
                            )
                        },
                    )?;
                }
                Opcode::Invokevirtual(member) if boxes::box_call(member, true).is_some() => {
                    let call = boxes::box_call(member, true).expect("llamada");
                    self.box_call(&mut b, call, &mut stack, status, arena, candidate.result)?;
                }
                // `Integer.TYPE` and its kin: the primitive type's `Class`.
                Opcode::Getstatic(member) if primitive_class(member).is_some() => {
                    let name = primitive_class(member).ok_or("clase primitiva")?;
                    let id = plain.ids[name];
                    let value = self.class_literal(&mut b, id)?;
                    stack.push(value);
                }
                Opcode::Getstatic(member) if library::locale_constant(member).is_some() => {
                    let index = library::locale_constant(member).expect("constante");
                    let locales = self.locales.ok_or("configuraciones regionales")?;
                    let locales = self.module.declare_data_in_func(locales, b.func);
                    let base = b.ins().symbol_value(types::I64, locales);
                    let offset = index as i64 * i64::from(library::LOCALE_BYTES);
                    stack.push(b.ins().iadd_imm_s(base, offset));
                }
                Opcode::Getstatic(member) if boxes::constant(member).is_some() => {
                    let value = boxes::constant(member).expect("constante");
                    stack.push(self.boolean_box(&mut b, value)?);
                }
                Opcode::Invokevirtual(member) | Opcode::Invokeinterface(member, _)
                    if objects::class_call(member).is_some() =>
                {
                    let call = objects::class_call(member).expect("llamada");
                    self.class_call(&mut b, call, &mut stack, status, candidate.result)?;
                }
                Opcode::Invokevirtual(member) | Opcode::Invokespecial(member)
                    if library::random_call(member, plain).is_some() =>
                {
                    let call = library::random_call(member, plain).expect("llamada");
                    self.random_call(&mut b, call, &mut stack, status, candidate.result)?;
                }
                Opcode::Invokevirtual(member) if strings::string_call(member).is_some() => {
                    let call = strings::string_call(member).expect("llamada");
                    self.string_call(&mut b, call, &mut stack, status, arena, candidate.result)?;
                }
                Opcode::Invokeinterface(member, _)
                    if strings::char_sequence_call(member).is_some() =>
                {
                    let call = strings::char_sequence_call(member).expect("llamada");
                    let builder_id = plain.ids[strings::STRING_BUILDER];
                    self.char_sequence_call(
                        &mut b,
                        call,
                        builder_id,
                        &mut stack,
                        status,
                        arena,
                        candidate.result,
                        |emitter, b| {
                            emitter.mark_refusal(b, &candidate, opcode)?;
                            refuse(b, status, candidate.result);
                            Ok(())
                        },
                    )?;
                }
                Opcode::Invokespecial(member) | Opcode::Invokevirtual(member)
                    if exceptions::throwable_call(
                        member,
                        matches!(opcode, Opcode::Invokespecial(_)),
                        plain,
                    )
                    .is_some() =>
                {
                    let call = exceptions::throwable_call(
                        member,
                        matches!(opcode, Opcode::Invokespecial(_)),
                        plain,
                    )
                    .expect("llamada");
                    self.throwable_call(&mut b, call, &mut stack, status, candidate.result)?;
                }
                Opcode::Invokespecial(member) | Opcode::Invokevirtual(member)
                    if strings::builder_call(
                        member,
                        matches!(opcode, Opcode::Invokespecial(_)),
                    )
                    .is_some() =>
                {
                    let call =
                        strings::builder_call(member, matches!(opcode, Opcode::Invokespecial(_)))
                            .expect("llamada");
                    self.builder_call(&mut b, call, &mut stack, status, arena, candidate.result)?;
                }
                Opcode::Invokevirtual(member) | Opcode::Invokeinterface(member, _)
                    if objects::object_call(member, plain).is_some() =>
                {
                    let call = objects::object_call(member, plain).expect("llamada");
                    self.object_call(&mut b, call, &mut stack, status, arena, candidate.result)?;
                }
                Opcode::Invokespecial(member)
                | Opcode::Invokevirtual(member)
                | Opcode::Invokeinterface(member, _) => {
                    let targets = plain
                        .dispatch(member, !matches!(opcode, Opcode::Invokespecial(_)))
                        .unwrap_or_default();
                    let (parameters, returned) =
                        match targets.iter().find_map(|(_, target)| ids.get(target)) {
                            Some((_, parameters, returned)) => (parameters.clone(), *returned),
                            None => {
                                let (mut parameters, returned) =
                                    method_kinds(&member.name_and_type.descriptor)
                                        .ok_or("despacho")?;
                                parameters.insert(0, Kind::Ref);
                                (parameters, returned)
                            }
                        };
                    let mut arguments: Vec<Value> = stack.split_off(stack.len() - parameters.len());
                    null_check(&mut b, status, candidate.result, arguments[0]);
                    arguments.extend([status, arena]);
                    // On a mixed interface a server object's call goes to the table (or reports
                    // `UNSUPPORTED` without a slot); a module object's dispatches below.
                    // So is a JDK interface's whose method has a slot on the server, as a
                    // NeoForge `DeferredHolder` a mod keeps as its `Supplier`, and `Enum`'s.
                    let mixed = (matches!(opcode, Opcode::Invokeinterface(..))
                        || member.class_name == "java/lang/Enum"
                        || (matches!(opcode, Opcode::Invokevirtual(_)) && plain.shared.contains(member.class_name.as_ref())))
                        .then(|| member_key(member))
                        .filter(|key| {
                            plain.mixed.contains(&key.0)
                                || plain.shared.contains(&key.0)
                                || ((key.0 == "java/lang/Enum" || key.0.starts_with("java/util/function/")) && plain.host_slots.contains_key(key))
                        });
                    let merged = mixed.as_ref().map(|key| {
                        let merged = b.create_block();
                        if returned != Kind::Void {
                            b.append_block_param(merged, returned.ty());
                        }
                        let server = b.create_block();
                        let module = b.create_block();
                        let id = b.ins().load(types::I64, MemFlagsData::new(), arguments[0], 0);
                        let is_server = b.ins().icmp_imm_s(IntCC::Equal, id, plain.ids[host::FOREIGN]);
                        b.ins().brif(is_server, server, &[], module, &[]);
                        b.switch_to_block(server);
                        (merged, module, key.clone())
                    });
                    if let Some((merged, module, key)) = &merged {
                        // An `Object` crosses as the server's, as `equals`'s argument does.
                        let types = plain.object_wire_types();
                        let wired = plain
                            .host_slots
                            .get(key)
                            .copied()
                            .zip(host::wires(&key.2, types));
                        let value = if let Some((slot, (wires, wire))) = wired {
                            let values = &arguments[1..arguments.len() - 2];
                            let word = self.host_word(&mut b, slot, arguments[0], &wires, values, status, arena)?;
                            host::unwire(&mut b, wire, word)
                        } else {
                            // Only a server object's call is refused here, at run time.
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                            let code = b.ins().iconst(types::I32, unsupported_code());
                            b.ins().store(MemFlagsData::new(), code, status, 0);
                            (returned != Kind::Void).then(|| zero(&mut b, returned))
                        };
                        let results: Vec<_> = value.into_iter().map(Into::into).collect();
                        b.ins().jump(*merged, &results);
                        b.switch_to_block(*module);
                    }
                    let value = if targets.is_empty() {
                        self.mark_refusal(&mut b, &candidate, opcode)?;
                        refuse(&mut b, status, candidate.result);
                        (returned != Kind::Void).then(|| zero(&mut b, returned))
                    } else if let [(_, callee)] = targets.as_slice()
                        && references.contains_key(callee)
                    {
                        let call = b.ins().call(references[callee], &arguments);
                        b.inst_results(call).first().copied()
                    } else if targets.len() >= SHARED_DISPATCH {
                        let id = self.dispatcher(&candidate, opcode, member_key(member), &targets, (&parameters, returned), ids)?;
                        let dispatcher = self.module.declare_func_in_func(id, b.func);
                        let call = b.ins().call(dispatcher, &arguments);
                        b.inst_results(call).first().copied()
                    } else {
                        // Virtual dispatch on the receiver's class id.
                        let joined = b.create_block();
                        if returned != Kind::Void {
                            b.append_block_param(joined, returned.ty());
                        }
                        let id = b
                            .ins()
                            .load(types::I64, MemFlagsData::new(), arguments[0], 0);
                        let mut switch = cranelift_frontend::Switch::new();
                        let mut blocks = Vec::new();
                        for (classes, callee) in &targets {
                            let block = b.create_block();
                            for &class in classes {
                                switch.set_entry(class as u128, block);
                            }
                            blocks.push((block, callee));
                        }
                        // Every receiver's id has an entry; the default is never taken.
                        switch.emit(&mut b, id, blocks[0].0);
                        for (block, callee) in blocks {
                            b.switch_to_block(block);
                            let Some(&reference) = references.get(callee) else {
                                self.mark_refusal(&mut b, &candidate, opcode)?;
                                let code = b.ins().iconst(types::I32, unsupported_code());
                                b.ins().store(MemFlagsData::new(), code, status, 0);
                                let results: Vec<_> = (returned != Kind::Void)
                                    .then(|| zero(&mut b, returned).into())
                                    .into_iter()
                                    .collect();
                                b.ins().jump(joined, &results);
                                continue;
                            };
                            let call = b.ins().call(reference, &arguments);
                            let results: Vec<_> = b
                                .inst_results(call)
                                .iter()
                                .map(|&value| value.into())
                                .collect();
                            b.ins().jump(joined, &results);
                        }
                        b.switch_to_block(joined);
                        b.block_params(joined).first().copied()
                    };
                    let value = if let Some((merged, _, _)) = merged {
                        let results: Vec<_> = value.into_iter().map(Into::into).collect();
                        b.ins().jump(merged, &results);
                        b.switch_to_block(merged);
                        b.block_params(merged).first().copied()
                    } else {
                        value
                    };
                    let thrown = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
                    let propagate = b.create_block();
                    let continue_block = b.create_block();
                    b.ins().brif(thrown, propagate, &[], continue_block, &[]);
                    b.switch_to_block(propagate);
                    exceptions::unwind(&mut b, candidate.result);
                    b.switch_to_block(continue_block);
                    if returned != Kind::Void {
                        stack.push(value.ok_or("llamada sin resultado")?);
                    }
                }
                // What a rewrite left in place of a removed instruction.
                Opcode::Nop => {}
                Opcode::Pop => {
                    pop(&mut stack)?;
                }
                Opcode::Pop2 => {
                    let value = pop(&mut stack)?;
                    if b.func.dfg.value_type(value).bits() < 64 {
                        pop(&mut stack)?;
                    }
                }
                Opcode::Dup => {
                    let value = *stack.last().ok_or("pila vacía")?;
                    stack.push(value);
                }
                Opcode::Dup2 => {
                    let value = *stack.last().ok_or("pila vacía")?;
                    if b.func.dfg.value_type(value).bits() == 64 {
                        stack.push(value);
                    } else {
                        let len = stack.len();
                        stack.extend_from_within(len - 2..);
                    }
                }
                Opcode::Swap => {
                    let len = stack.len();
                    stack.swap(len - 1, len - 2);
                }
                Opcode::DupX1 => {
                    let len = stack.len();
                    stack.insert(len - 2, stack[len - 1]);
                }
                Opcode::DupX2 => {
                    let len = stack.len();
                    let under = if b.func.dfg.value_type(stack[len - 2]).bits() == 64 {
                        2
                    } else {
                        3
                    };
                    stack.insert(len - under, stack[len - 1]);
                }
                Opcode::Dup2X1 => {
                    let len = stack.len();
                    if b.func.dfg.value_type(stack[len - 1]).bits() == 64 {
                        stack.insert(len - 2, stack[len - 1]);
                    } else {
                        let pair = [stack[len - 2], stack[len - 1]];
                        stack.splice(len - 3..len - 3, pair);
                    }
                }
                Opcode::Ireturn | Opcode::Lreturn | Opcode::Freturn | Opcode::Dreturn => {
                    let value = pop(&mut stack)?;
                    if synchronized {
                        self.monitors(&mut b, -1)?;
                    }
                    b.ins().return_(&[value]);
                    reachable = false;
                }
                Opcode::Invokestatic(member) => {
                    if let Some(call) = math_call(member) {
                        let (parameters, _) = math_signature(call);
                        let arguments: Vec<Value> = stack.split_off(stack.len() - parameters.len());
                        let value = match call {
                            MathCall::AbsInt | MathCall::AbsLong => b.ins().iabs(arguments[0]),
                            MathCall::AbsFloat | MathCall::AbsDouble => b.ins().fabs(arguments[0]),
                            MathCall::Sqrt => b.ins().sqrt(arguments[0]),
                            MathCall::MinInt | MathCall::MinLong => {
                                b.ins().smin(arguments[0], arguments[1])
                            }
                            MathCall::MaxInt | MathCall::MaxLong => {
                                b.ins().smax(arguments[0], arguments[1])
                            }
                            // Cranelift's fmin/fmax propagate NaN and order -0.0 below 0.0, as Java.
                            MathCall::MinFloat | MathCall::MinDouble => {
                                b.ins().fmin(arguments[0], arguments[1])
                            }
                            MathCall::MaxFloat | MathCall::MaxDouble => {
                                b.ins().fmax(arguments[0], arguments[1])
                            }
                            MathCall::FloorDivInt | MathCall::FloorDivLong => floor_divide(
                                &mut b,
                                status,
                                candidate.result,
                                arguments[0],
                                arguments[1],
                                false,
                            ),
                            MathCall::FloorModInt | MathCall::FloorModLong => floor_divide(
                                &mut b,
                                status,
                                candidate.result,
                                arguments[0],
                                arguments[1],
                                true,
                            ),
                        };
                        stack.push(value);
                    } else if let Some(call) = boxes::box_call(member, false) {
                        self.box_call(&mut b, call, &mut stack, status, arena, candidate.result)?;
                    } else if let Some(call) = strings::static_runtime(member) {
                        self.static_string_call(
                            &mut b,
                            call,
                            &mut stack,
                            status,
                            arena,
                            candidate.result,
                        )?;
                    } else if let Some(piece) = strings::static_call(member) {
                        self.concat(
                            &mut b,
                            &[piece],
                            &mut stack,
                            status,
                            arena,
                            candidate.result,
                        )?;
                    } else if let Some(call) = collections::list_factory(member) {
                        self.list_factory(
                            &mut b,
                            call,
                            &mut stack,
                            status,
                            arena,
                            candidate.result,
                        )?;
                    } else if let Some(call) = objects::objects_call(member) {
                        self.objects_call(
                            &mut b,
                            call,
                            &mut stack,
                            status,
                            arena,
                            candidate.result,
                        )?;
                    } else if let Some(call) = library::library_call(member) {
                        let (parameters, _) = call.signature();
                        let arguments: Vec<Value> = stack.split_off(stack.len() - parameters.len());
                        let value =
                            self.library_call(&mut b, call, &arguments, status, candidate.result)?;
                        stack.push(value);
                    } else {
                        initialize_for_use(
                            &mut b,
                            initializer_refs
                                .get(member.class_name.as_ref())
                                .filter(|_| member.class_name != candidate.class)
                                .copied(),
                            status,
                            candidate.result,
                        );
                        let callee = (
                            member.class_name.to_string(),
                            member.name_and_type.name.to_string(),
                            member.name_and_type.descriptor.to_string(),
                        );
                        let (parameters, returned) = match ids.get(&callee) {
                            Some((_, parameters, returned)) => (parameters.clone(), *returned),
                            None => method_kinds(&callee.2).ok_or("llamada")?,
                        };
                        let mut arguments: Vec<Value> =
                            stack.split_off(stack.len() - parameters.len());
                        arguments.extend([status, arena]);
                        let value = if let Some(&reference) = references.get(&callee) {
                            let call = b.ins().call(reference, &arguments);
                            b.inst_results(call).first().copied()
                        } else {
                            // The callee did not compile: the check below returns at once.
                            self.mark_refusal(&mut b, &candidate, opcode)?;
                            let code = b.ins().iconst(types::I32, unsupported_code());
                            b.ins().store(MemFlagsData::new(), code, status, 0);
                            (returned != Kind::Void).then(|| zero(&mut b, returned))
                        };
                        // A callee that threw leaves the status set: return at once.
                        let thrown = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
                        let propagate = b.create_block();
                        let continue_block = b.create_block();
                        b.ins().brif(thrown, propagate, &[], continue_block, &[]);
                        b.switch_to_block(propagate);
                        exceptions::unwind(&mut b, candidate.result);
                        b.switch_to_block(continue_block);
                        if returned != Kind::Void {
                            stack.push(value.ok_or("llamada sin resultado")?);
                        }
                    }
                }
                _ => return Err(format!("instrucción {} sin lowering", opcode_name(opcode)).into()),
            }
        }
        if let (Some(at), Some(unwind_block)) = (at, unwind_block) {
            exceptions::lower_unwind(
                self,
                &mut b,
                unwind_block,
                &candidate.handlers,
                &blocks,
                plain,
                at,
                status,
                arena,
                candidate.result,
            )?;
        }
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(())
    }

    /// An initializer that sets `UNSUPPORTED`, for a class whose `<clinit>` did not compile.
    /// With `PUMPKIN_AOT_TRACE` it names the class (`SITE n`).
    fn refusal(&mut self, class: &str) -> Result<FuncId> {
        let pointer = self.module.target_config().pointer_type();
        let mut context = self.module.make_context();
        context.func.signature.params.push(AbiParam::new(pointer));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)?;
        context.func.name = UserFuncName::user(0, id.as_u32());
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let status = b.block_params(entry)[0];
        let code = b.ins().iconst(types::I32, unsupported_code());
        if let Some((address, _)) = self.barrier_site(&mut b, 0)? {
            self.refusal_sites += 1;
            eprintln!("SITE {} {class}.<clinit>()V: no compiló", self.refusal_sites);
            let site = b.ins().iconst(types::I64, self.refusal_sites);
            b.ins().store(MemFlagsData::new(), site, address, 0);
        }
        b.ins().store(MemFlagsData::new(), code, status, 0);
        b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }

    /// The write barrier before a modelled collection, map, iterator or builder changes:
    /// one reached from a static field may not come to hold a call's objects.
    pub(super) fn guard_mutation(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        arena: Value,
        status: Value,
        result: Kind,
        object: Value,
    ) -> Result<()> {
        let permanent = self.permanent_arena(b)?;
        let site = self.barrier_site(b, -100_004)?;
        write_barrier(b, arena, permanent, status, result, object, site);
        Ok(())
    }

    /// With `PUMPKIN_AOT_TRACE`, stores an emitted refusal's code (-2000nn, numbered in the
    /// source order of the frontend's files) in `REFUSAL_SITE`.
    pub(super) fn mark_unsupported(&mut self, b: &mut FunctionBuilder<'_>, code: i64) -> Result<()> {
        if let Some((address, code)) = self.barrier_site(b, code)? {
            let code = b.ins().iconst(types::I64, code);
            b.ins().store(MemFlagsData::new(), code, address, 0);
        }
        Ok(())
    }

    /// With `PUMPKIN_AOT_TRACE`, the address of `REFUSAL_SITE` and a barrier's own code, which
    /// it stores when it refuses: -100001 a static, -100002 an array, -100003 a field and
    /// -100004 a helper's store.
    pub(super) fn barrier_site(&mut self, b: &mut FunctionBuilder<'_>, code: i64) -> Result<Option<(Value, i64)>> {
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_none() {
            return Ok(None);
        }
        let data = self
            .module
            .declare_data(REFUSAL_SITE, Linkage::Export, true, false)?;
        let data = self.module.declare_data_in_func(data, b.func);
        Ok(Some((b.ins().symbol_value(types::I64, data), code)))
    }

    /// With `PUMPKIN_AOT_TRACE`, a refusal also stores its site in `REFUSAL_SITE`, and the
    /// trace prints `SITE <id>` with the method and operation, so a run can name it.
    fn mark_refusal(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        candidate: &Candidate<'_, '_>,
        opcode: &Opcode<'_>,
    ) -> Result<()> {
        trace_refusal(candidate, opcode);
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_none() {
            return Ok(());
        }
        self.refusal_sites += 1;
        eprintln!(
            "SITE {} {}.{}{}: {opcode:?}",
            self.refusal_sites, candidate.class, candidate.method.name, candidate.method.descriptor
        );
        let data = self
            .module
            .declare_data(REFUSAL_SITE, Linkage::Export, true, false)?;
        let data = self.module.declare_data_in_func(data, b.func);
        let address = b.ins().symbol_value(types::I64, data);
        let site = b.ins().iconst(types::I64, self.refusal_sites);
        b.ins().store(MemFlagsData::new(), site, address, 0);
        Ok(())
    }

    /// With `PUMPKIN_AOT_TRACE_CASTS`, a cast that fails prints what `object` is and the code
    /// that led to it (`CAST`), with the last site marked (`mark_refusal`).
    fn cast_failed(&mut self, b: &mut FunctionBuilder<'_>, object: Value) -> Result<()> {
        if std::env::var_os("PUMPKIN_AOT_TRACE_CASTS").is_none() {
            return Ok(());
        }
        let mut signature = self.module.make_signature();
        signature.params.extend([AbiParam::new(types::I64); 2]);
        let failed = self.module.declare_function("pumpkin_cast_failed", Linkage::Import, &signature)?;
        let failed = self.module.declare_func_in_func(failed, b.func);
        let site = b.ins().iconst(types::I64, self.refusal_sites);
        b.ins().call(failed, &[object, site]);
        Ok(())
    }

    /// Whether the class `id` is one of `family`, as an `I8`: of a few by comparing, of more by
    /// looking its bit up, so a test costs the same for a class as for an interface thousands
    /// implement.
    fn member(&mut self, b: &mut FunctionBuilder<'_>, id: Value, family: &[i64]) -> Result<Value> {
        let mut family = family.to_vec();
        family.sort_unstable();
        family.dedup();
        let id = if b.func.dfg.value_type(id) == types::I64 { id } else { b.ins().sextend(types::I64, id) };
        let mut runs: Vec<(i64, i64)> = Vec::new();
        for &class in &family {
            match runs.last_mut() {
                Some((_, last)) if *last + 1 == class => *last = class,
                _ => runs.push((class, class)),
            }
        }
        if runs.len() <= 3 {
            let mut member = None;
            for (first, last) in runs {
                let offset = b.ins().iadd_imm_s(id, -first);
                let span = b.ins().iconst(types::I64, last - first);
                let inside = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, offset, span);
                member = Some(member.map_or(inside, |member| b.ins().bor(member, inside)));
            }
            return Ok(member.unwrap_or_else(|| b.ins().iconst(types::I8, 0)));
        }
        let (first, last) = (family[0], family[family.len() - 1]);
        let data = if let Some(&data) = self.type_sets.get(&family) {
            data
        } else {
            let mut bits = vec![0_u8; ((last - first) / 8 + 1) as usize];
            for class in &family {
                bits[((class - first) / 8) as usize] |= 1 << ((class - first) % 8);
            }
            let data = self.module.declare_anonymous_data(false, false)?;
            let mut description = cranelift_module::DataDescription::new();
            description.define(bits.into_boxed_slice());
            self.module.define_data(data, &description)?;
            self.type_sets.insert(family, data);
            data
        };
        let data = self.module.declare_data_in_func(data, b.func);
        let offset = b.ins().iadd_imm_s(id, -first);
        let span = b.ins().iconst(types::I64, last - first);
        let inside = b.ins().icmp(IntCC::UnsignedLessThanOrEqual, offset, span);
        let zero = b.ins().iconst(types::I64, 0);
        // An id outside reads the first byte, and `inside` answers for it.
        let offset = b.ins().select(inside, offset, zero);
        let byte = b.ins().ushr_imm_u(offset, 3);
        let table = b.ins().symbol_value(types::I64, data);
        let at = b.ins().iadd(table, byte);
        let bits = b.ins().uload8(types::I64, MemFlagsData::new(), at, 0);
        let shift = b.ins().band_imm_u(offset, 7);
        let bits = b.ins().ushr(bits, shift);
        let bit = b.ins().ireduce(types::I8, bits);
        Ok(b.ins().band(inside, bit))
    }

    /// The function that calls the body of `method` its receiver's class has, one for all the
    /// calls of it: each would have its own table and thousands of calls else.
    fn dispatcher(
        &mut self,
        candidate: &Candidate<'_, '_>,
        opcode: &Opcode<'_>,
        method: Key,
        targets: &[(Vec<i64>, Key)],
        (parameters, returned): (&[Kind], Kind),
        ids: &HashMap<Key, (FuncId, Vec<Kind>, Kind)>,
    ) -> Result<FuncId> {
        if let Some(&id) = self.dispatchers.get(&method) {
            return Ok(id);
        }
        let mut context = self.module.make_context();
        context.func.signature = java_signature(self.module, parameters, returned);
        let id = self.module.declare_anonymous_function(&context.func.signature)?;
        if profiled() {
            eprintln!("FN {:x} REPARTO {}.{}{}", id.as_u32(), method.0, method.1, method.2);
        }
        self.dispatchers.insert(method, id);
        context.func.name = UserFuncName::user(0, id.as_u32());
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let arguments = b.block_params(entry).to_vec();
        let status = arguments[arguments.len() - 2];
        let class = b.ins().load(types::I64, MemFlagsData::new(), arguments[0], 0);
        let mut switch = cranelift_frontend::Switch::new();
        let mut blocks = Vec::new();
        for (classes, callee) in targets {
            let block = b.create_block();
            for &class in classes {
                switch.set_entry(class as u128, block);
            }
            blocks.push((block, callee));
        }
        // Every receiver's id has an entry; the default is never taken.
        switch.emit(&mut b, class, blocks[0].0);
        for (block, callee) in blocks {
            b.switch_to_block(block);
            if let Some(&(callee, ..)) = ids.get(callee) {
                let callee = self.module.declare_func_in_func(callee, b.func);
                let call = b.ins().call(callee, &arguments);
                let results = b.inst_results(call).to_vec();
                b.ins().return_(&results);
            } else {
                self.mark_refusal(&mut b, candidate, opcode)?;
                // Not `refuse`, which would go to the handlers of the method being compiled.
                let code = b.ins().iconst(types::I32, unsupported_code());
                b.ins().store(MemFlagsData::new(), code, status, 0);
                let results: Vec<Value> = (returned != Kind::Void).then(|| zero(&mut b, returned)).into_iter().collect();
                b.ins().return_(&results);
            }
        }
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }

    /// Adds `delta` to the count of monitors held (`INITIALIZING`'s second word).
    fn monitors(&mut self, b: &mut FunctionBuilder<'_>, delta: i64) -> Result<()> {
        let data = self
            .module
            .declare_data(INITIALIZING, Linkage::Export, true, false)?;
        let data = self.module.declare_data_in_func(data, b.func);
        let address = b.ins().symbol_value(types::I64, data);
        let held = b.ins().load(types::I64, MemFlagsData::new(), address, 8);
        let held = b.ins().iadd_imm_s(held, delta);
        b.ins().store(MemFlagsData::new(), held, address, 8);
        Ok(())
    }

    /// Stores a field of a module's object, which is not null.
    fn put_field(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        member: &MemberRef<'_>,
        plain: &Plain,
        (object, mut value): (Value, Value),
        (status, arena, result): (Value, Value, Kind),
    ) -> Result<()> {
        let &(kind, narrow, offset) = field_of(plain, member).ok_or("campo")?;
        if kind == Kind::Ref {
            let permanent = self.permanent_arena(b)?;
            let site = self.barrier_site(b, -100_003)?;
            write_barrier(b, arena, permanent, status, result, object, site);
        }
        if kind == Kind::Int {
            value = match narrow {
                Narrow::None => value,
                Narrow::Boolean => b.ins().band_imm_s(value, 1),
                Narrow::Byte => {
                    let small = b.ins().ireduce(types::I8, value);
                    b.ins().sextend(types::I32, small)
                }
                Narrow::Short => {
                    let small = b.ins().ireduce(types::I16, value);
                    b.ins().sextend(types::I32, small)
                }
                Narrow::Char => {
                    let small = b.ins().ireduce(types::I16, value);
                    b.ins().uextend(types::I32, small)
                }
            };
        }
        b.ins().store(MemFlagsData::new(), value, object, offset);
        Ok(())
    }

    /// The address of the permanent arena's header.
    fn permanent_arena(&mut self, b: &mut FunctionBuilder<'_>) -> Result<Value> {
        let data = self
            .module
            .declare_data(PERMANENT_ARENA, Linkage::Export, true, false)?;
        let data = self.module.declare_data_in_func(data, b.func);
        Ok(b.ins().symbol_value(types::I64, data))
    }

    /// A class's initialization: superclass first, then its `<clinit>` once, in the permanent
    /// arena. `flag` is 0 before, 1 once started (a recursive use proceeds, as in Java) and 2
    /// after a failure, which every later use reports.
    fn initializer(
        &mut self,
        class: &str,
        id: FuncId,
        flag: cranelift_module::DataId,
        parents: &[FuncId],
        clinit: Option<FuncId>,
        (permanent, initializing): (cranelift_module::DataId, cranelift_module::DataId),
    ) -> Result<()> {
        let pointer = self.module.target_config().pointer_type();
        let mut context = self.module.make_context();
        context.func.signature.params.push(AbiParam::new(pointer));
        context.func.name = UserFuncName::user(0, id.as_u32());
        let flag = self.module.declare_data_in_func(flag, &mut context.func);
        let permanent = self
            .module
            .declare_data_in_func(permanent, &mut context.func);
        let initializing = self
            .module
            .declare_data_in_func(initializing, &mut context.func);
        let parents: Vec<_> = parents
            .iter()
            .map(|&id| self.module.declare_func_in_func(id, &mut context.func))
            .collect();
        let clinit = clinit.map(|id| self.module.declare_func_in_func(id, &mut context.func));
        let mut signature = self.module.make_signature();
        signature.params.extend([AbiParam::new(pointer); 2]);
        let reserve_arena =
            self.module.declare_function("pumpkin_arena_reserve", Linkage::Import, &signature)?;
        let reserve_arena = self.module.declare_func_in_func(reserve_arena, &mut context.func);
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let status = b.block_params(entry)[0];
        let flag = b.ins().symbol_value(pointer, flag);
        let state = b.ins().load(types::I64, MemFlagsData::new(), flag, 0);
        let fail = b.create_block();
        let not_started = b.create_block();
        let started = b.create_block();
        b.ins().brif(state, started, &[], not_started, &[]);
        b.switch_to_block(started);
        let erroneous = b.ins().icmp_imm_s(IntCC::Equal, state, 2);
        let done = b.create_block();
        let other = b.create_block();
        b.ins().brif(erroneous, fail, &[], other, &[]);
        b.switch_to_block(other);
        // 3: refused, as a `<clinit>` that met what the frontend does not model.
        let refused = b.ins().icmp_imm_s(IntCC::Equal, state, 3);
        let refuse = b.create_block();
        b.ins().brif(refused, refuse, &[], done, &[]);
        b.switch_to_block(refuse);
        let code = b.ins().iconst(types::I32, unsupported_code());
        // The refusal its `<clinit>` met before, with the frontend's line in the high half.
        let why = if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
            let cell = self.module.declare_anonymous_data(true, false)?;
            let mut description = cranelift_module::DataDescription::new();
            description.define_zeroinit(8);
            self.module.define_data(cell, &description)?;
            Some(self.module.declare_data_in_func(cell, b.func))
        } else {
            None
        };
        if let (Some(why), Some((address, _))) = (why, self.barrier_site(&mut b, 0)?) {
            let why = b.ins().symbol_value(types::I64, why);
            let site = b.ins().load(types::I64, MemFlagsData::new(), why, 0);
            b.ins().store(MemFlagsData::new(), site, address, 0);
        }
        b.ins().store(MemFlagsData::new(), code, status, 0);
        b.ins().return_(&[]);
        b.switch_to_block(done);
        b.ins().return_(&[]);
        b.switch_to_block(not_started);
        let one = b.ins().iconst(types::I64, 1);
        b.ins().store(MemFlagsData::new(), one, flag, 0);
        let check = |b: &mut FunctionBuilder<'_>| {
            let failed = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
            let next = b.create_block();
            b.ins().brif(failed, fail, &[], next, &[]);
            b.switch_to_block(next);
        };
        for &parent in &parents {
            b.ins().call(parent, &[status]);
            check(&mut b);
        }
        if let Some(clinit) = clinit {
            let permanent = b.ins().symbol_value(pointer, permanent);
            let end = b.ins().load(types::I64, MemFlagsData::new(), permanent, 8);
            let reserve = b.create_block();
            let ready = b.create_block();
            b.ins().brif(end, ready, &[], reserve, &[]);
            b.switch_to_block(reserve);
            let bytes = b.ins().iconst(pointer, PERMANENT_BYTES);
            b.ins().call(reserve_arena, &[permanent, bytes]);
            b.ins().jump(ready, &[]);
            b.switch_to_block(ready);
            let counter = b.ins().symbol_value(pointer, initializing);
            let running = b.ins().load(types::I64, MemFlagsData::new(), counter, 0);
            let more = b.ins().iadd_imm_s(running, 1);
            b.ins().store(MemFlagsData::new(), more, counter, 0);
            b.ins().call(clinit, &[status, permanent]);
            b.ins().store(MemFlagsData::new(), running, counter, 0);
            check(&mut b);
        }
        b.ins().return_(&[]);
        b.switch_to_block(fail);
        // An `UNSUPPORTED` initialization is refused, not Java's failure: the status stays.
        let failed = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
        let low = b.ins().band_imm_u(failed, 0xff);
        let unsupported = b
            .ins()
            .icmp_imm_s(IntCC::Equal, low, exceptions::UNSUPPORTED);
        let mark_refused = b.create_block();
        let mark_failed = b.create_block();
        b.ins()
            .brif(unsupported, mark_refused, &[], mark_failed, &[]);
        b.switch_to_block(mark_refused);
        let three = b.ins().iconst(types::I64, 3);
        b.ins().store(MemFlagsData::new(), three, flag, 0);
        if let (Some(why), Some((address, _))) = (why, self.barrier_site(&mut b, 0)?) {
            let site = b.ins().load(types::I64, MemFlagsData::new(), address, 0);
            let low = b.ins().ireduce(types::I32, site);
            let low = b.ins().uextend(types::I64, low);
            let status = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
            let line = b.ins().ushr_imm_u(status, 8);
            let line = b.ins().uextend(types::I64, line);
            let line = b.ins().ishl_imm_u(line, 32);
            let site = b.ins().bor(low, line);
            let why = b.ins().symbol_value(types::I64, why);
            b.ins().store(MemFlagsData::new(), site, why, 0);
        }
        b.ins().return_(&[]);
        b.switch_to_block(mark_failed);
        let two = b.ins().iconst(types::I64, 2);
        b.ins().store(MemFlagsData::new(), two, flag, 0);
        // With `PUMPKIN_AOT_TRACE`, the first `<clinit>` that failed names itself (`SITE n`)
        // and the exception's status in `INIT_FAILURE`.
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
            let data = self.module.declare_data(INIT_FAILURE, Linkage::Export, true, false)?;
            let data = self.module.declare_data_in_func(data, b.func);
            let address = b.ins().symbol_value(types::I64, data);
            self.refusal_sites += 1;
            eprintln!("SITE {} {class}.<clinit>()V: lanzó una excepción", self.refusal_sites);
            let site = b.ins().load(types::I64, MemFlagsData::new(), address, 0);
            let low = b.ins().uextend(types::I64, low);
            let ours = b.ins().iadd_imm_s(low, self.refusal_sites * 256);
            let none = b.ins().icmp_imm_s(IntCC::Equal, site, 0);
            let site = b.ins().select(none, ours, site);
            b.ins().store(MemFlagsData::new(), site, address, 0);
        }
        let code = b.ins().iconst(types::I32, INITIALIZATION_ERROR);
        b.ins().store(MemFlagsData::new(), code, status, 0);
        b.ins().return_(&[]);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(())
    }

    /// `extern "C" fn(args: *const i64, out: *mut i64) -> i32` around a compiled method. With
    /// `shared`, `fn(args, out, arena)`: the call allocates in the arena of the call it runs
    /// inside, as when the server calls the module again from one of its slots, so the outer
    /// call's objects may come to point at the inner one's.
    fn export(
        &mut self,
        symbol: &str,
        internal: FuncId,
        initializer: Option<FuncId>,
        parameters: &[Kind],
        result: Kind,
        shared: bool,
    ) -> Result<()> {
        let pointer = self.module.target_config().pointer_type();
        let mut context = self.module.make_context();
        context
            .func
            .signature
            .params
            .extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
        if shared {
            context.func.signature.params.push(AbiParam::new(pointer));
        }
        context
            .func
            .signature
            .returns
            .push(AbiParam::new(types::I32));
        let id = self
            .module
            .declare_function(symbol, Linkage::Export, &context.func.signature)?;
        context.func.name = UserFuncName::user(0, id.as_u32());
        let callee = self
            .module
            .declare_func_in_func(internal, &mut context.func);
        let calloc = self
            .module
            .declare_func_in_func(self.calloc, &mut context.func);
        let free = self
            .module
            .declare_func_in_func(self.free, &mut context.func);
        let initializer =
            initializer.map(|id| self.module.declare_func_in_func(id, &mut context.func));
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        let (args, out) = (params[0], params[1]);
        let slot = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, 4, 2));
        let status = b.ins().stack_addr(pointer, slot, 0);
        let zero_status = b.ins().iconst(types::I32, 0);
        b.ins().store(MemFlagsData::new(), zero_status, status, 0);
        // The call's arena: `[next, end]` over a zeroed block, freed after the call. A failed
        // `calloc` leaves `end` at 0, so every allocation reports `ARENA_FULL`. A shared call
        // uses the one it is given and frees nothing.
        let (arena, base) = if shared {
            (params[2], None)
        } else {
            let one = b.ins().iconst(pointer, 1);
            let bytes = b.ins().iconst(pointer, ARENA_BYTES);
            let call = b.ins().call(calloc, &[one, bytes]);
            let base = b.inst_results(call)[0];
            let zero_pointer = b.ins().iconst(pointer, 0);
            let limit = b.ins().iadd(base, bytes);
            let end = b.ins().select(base, limit, zero_pointer);
            let arena_slot = b.create_sized_stack_slot(StackSlotData::new(
                StackSlotKind::ExplicitSlot,
                exceptions::ARENA_HEADER as u32,
                3,
            ));
            let arena = b.ins().stack_addr(pointer, arena_slot, 0);
            b.ins().store(MemFlagsData::new(), base, arena, 0);
            b.ins().store(MemFlagsData::new(), end, arena, 8);
            b.ins().store(MemFlagsData::new(), zero_pointer, arena, ARENA_REFILL);
            (arena, Some(base))
        };
        let mut arguments = Vec::with_capacity(parameters.len() + 2);
        for (index, kind) in parameters.iter().enumerate() {
            let raw = b
                .ins()
                .load(types::I64, MemFlagsData::new(), args, (index * 8) as i32);
            arguments.push(match kind {
                Kind::Long => raw,
                Kind::Double => b.ins().bitcast(types::F64, MemFlagsData::new(), raw),
                Kind::Int => b.ins().ireduce(types::I32, raw),
                Kind::Float => {
                    let bits = b.ins().ireduce(types::I32, raw);
                    b.ins().bitcast(types::F32, MemFlagsData::new(), bits)
                }
                // A string or a server object, which the server owns.
                Kind::Ref => raw,
                Kind::Void => return Err("exportación con objetos".into()),
            });
        }
        arguments.extend([status, arena]);
        // Java initializes the method's class before the call.
        if let Some(initializer) = initializer {
            b.ins().call(initializer, &[status]);
            let failed = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
            // A refused class still runs its methods; its statics report `UNSUPPORTED`.
            let low = b.ins().band_imm_u(failed, 0xff);
            let refused = b
                .ins()
                .icmp_imm_s(IntCC::Equal, low, exceptions::UNSUPPORTED);
            let zero_status = b.ins().iconst(types::I32, 0);
            let kept = b.ins().select(refused, zero_status, failed);
            b.ins().store(MemFlagsData::new(), kept, status, 0);
            let cleanup = b.create_block();
            let run = b.create_block();
            b.ins().brif(kept, cleanup, &[], run, &[]);
            b.switch_to_block(cleanup);
            if let Some(base) = base {
                b.ins().call(free, &[base]);
            }
            b.ins().return_(&[kept]);
            b.switch_to_block(run);
        }
        let call = b.ins().call(callee, &arguments);
        let value = b.inst_results(call).first().copied();
        let raw = match (result, value) {
            // A `void` method reports through its status and the server's calls only.
            (Kind::Void, _) => b.ins().iconst(types::I64, 0),
            (_, None) => return Err("exportación sin resultado".into()),
            (result, Some(value)) => match result {
                Kind::Long => value,
                Kind::Double => b.ins().bitcast(types::I64, MemFlagsData::new(), value),
                Kind::Int => b.ins().sextend(types::I64, value),
                Kind::Float => {
                    let bits = b.ins().bitcast(types::I32, MemFlagsData::new(), value);
                    b.ins().uextend(types::I64, bits)
                }
                // Only a hosted method returns an object, and only a server object: the
                // server's own wrapper, which outlives the call's arena.
                Kind::Ref => value,
                Kind::Void => return Err("exportación con objetos".into()),
            },
        };
        b.ins().store(MemFlagsData::new(), raw, out, 0);
        let code = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
        // A thrown object reports its class id, read before the arena is freed.
        let thrown = b.ins().icmp_imm_s(IntCC::Equal, code, exceptions::THROWN);
        let read = b.create_block();
        let done = b.create_block();
        b.ins().brif(thrown, read, &[], done, &[]);
        b.switch_to_block(read);
        let object = b.ins().load(types::I64, MemFlagsData::new(), arena, 16);
        let class = b.ins().load(types::I64, MemFlagsData::new(), object, 0);
        b.ins().store(MemFlagsData::new(), class, out, 0);
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
        if let Some(base) = base {
            b.ins().call(free, &[base]);
        }
        b.ins().return_(&[code]);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(())
    }
}

/// The tag of a `char[]` header, for strings the server builds in the module's layout.
pub fn char_tag() -> i32 {
    Element::Char as i32 + 1
}

// `general_runtime.c` writes this tag on the `String[]` of `split`.
const _: () = assert!(Element::Ref as i64 + 1 == 9);

/// The tag of a `long[]` header, for the arrays the server builds for the module.
pub fn long_tag() -> i32 {
    Element::Long as i32 + 1
}

/// The tag of a `double[]` header.
pub fn double_tag() -> i32 {
    Element::Double as i32 + 1
}

/// The tag of an `int[]` header.
pub fn int_tag() -> i32 {
    Element::Int as i32 + 1
}

/// The tag of a `byte[]` header.
pub fn byte_tag() -> i32 {
    Element::Byte as i32 + 1
}

/// The tag of an array of server objects, which the server builds for the module.
pub fn opaque_tag() -> i32 {
    OPAQUE_TAG as i32
}

/// The bytes of an element of an array with this tag and whether it is a reference.
pub(super) fn array_element(tag: i32) -> Option<(usize, bool)> {
    use Element::{Boolean, Byte, Char, Double, Float, Int, Long, Ref, Short};
    let reference = tag == reference_tag() || tag == opaque_tag() || i64::from(tag) > TYPED_BASE;
    [Boolean, Byte, Char, Short, Int, Long, Float, Double, Ref]
        .into_iter()
        .find(|&element| reference || element as i32 + 1 == tag)
        .map(|element| (if reference { 8 } else { element.size() as usize }, reference))
}

/// The tag the module writes in an array of its references, `Element::Ref` plus one.
pub fn reference_tag() -> i32 {
    Element::Ref as i32 + 1
}

/// The C routines the generated code imports, compiled into every general module.
const RUNTIME: &str = include_str!("general_runtime.c");
/// `jdk/java/lang/Enum.java`, compiled.
const ENUM_CLASS: &[u8] = include_bytes!("jdk/Enum.class");
/// `jdk/java/lang/Record.java`, compiled.
const RECORD_CLASS: &[u8] = include_bytes!("jdk/Record.class");
/// Mixin's callback types, as `jdk/org/spongepowered/…` compiles them.
const MIXIN_CLASSES: [&[u8]; 5] = [
    include_bytes!("jdk/mixin/Cancellable.class"),
    include_bytes!("jdk/mixin/CancellationException.class"),
    include_bytes!("jdk/mixin/CallbackInfo.class"),
    include_bytes!("jdk/mixin/CallbackInfoReturnable.class"),
    include_bytes!("jdk/mixin/Operation.class"),
];
/// Library classes a mod uses through Minecraft, as `jdk/java/util/…`, `jdk/pumpkin/library`,
/// `jdk/com/google/gson/…` and `jdk/it/unimi/dsi/fastutil/…` compile them.
const LIBRARY_MODELS: [&[u8]; 177] = [
    include_bytes!("jdk/library/IntCollection.class"),
    include_bytes!("jdk/library/IntIterator.class"),
    include_bytes!("jdk/library/IntListIterator.class"),
    include_bytes!("jdk/library/IntArrayList$Each.class"),
    include_bytes!("jdk/library/IntAVLTreeSet.class"),
    include_bytes!("jdk/library/Int2IntMap.class"),
    include_bytes!("jdk/library/Int2IntOpenHashMap.class"),
    include_bytes!("jdk/library/IntList.class"),
    include_bytes!("jdk/library/CharSet.class"),
    include_bytes!("jdk/library/CharArraySet.class"),
    include_bytes!("jdk/library/IntSet.class"),
    include_bytes!("jdk/library/IntOpenHashSet.class"),
    include_bytes!("jdk/library/ImmutableStringReader.class"),
    include_bytes!("jdk/library/StringReader.class"),
    include_bytes!("jdk/library/AbstractIterator.class"),
    // What Minecraft's own classes use, compiled with the mod (`remap::official`).
    include_bytes!("jdk/library/AbstractDoubleList.class"),
    include_bytes!("jdk/library/AbstractDoubleList$Cursor.class"),
    include_bytes!("jdk/library/DoubleArrayList.class"),
    include_bytes!("jdk/library/DoubleDoubleImmutablePair.class"),
    include_bytes!("jdk/library/DoubleList.class"),
    include_bytes!("jdk/library/DoubleListIterator.class"),
    include_bytes!("jdk/library/DoubleLists.class"),
    include_bytes!("jdk/library/FloatArrays.class"),
    include_bytes!("jdk/library/FloatArraySet.class"),
    include_bytes!("jdk/library/FloatSet.class"),
    include_bytes!("jdk/library/Int2ObjectAVLTreeMap.class"),
    include_bytes!("jdk/library/Int2ObjectFunction.class"),
    include_bytes!("jdk/library/Long2ObjectFunction.class"),
    include_bytes!("jdk/library/Object2BooleanFunction.class"),
    include_bytes!("jdk/library/Object2BooleanMap.class"),
    include_bytes!("jdk/library/Object2BooleanOpenHashMap.class"),
    include_bytes!("jdk/library/Object2DoubleArrayMap.class"),
    include_bytes!("jdk/library/Object2DoubleMap.class"),
    include_bytes!("jdk/library/DoubleMath.class"),
    include_bytes!("jdk/library/MoreObjects.class"),
    include_bytes!("jdk/library/MoreObjects$ToStringHelper.class"),
    include_bytes!("jdk/library/Predicates.class"),
    include_bytes!("jdk/library/Iterables.class"),
    include_bytes!("jdk/library/Iterators$Kept.class"),
    include_bytes!("jdk/library/GuavaPredicate.class"),
    include_bytes!("jdk/library/GuavaMaps.class"),
    include_bytes!("jdk/library/BitSet.class"),
    // What DataFixerUpper's codecs use besides collections and Gson.
    include_bytes!("jdk/library/StreamBuilder.class"),
    include_bytes!("jdk/library/Object2IntMap.class"),
    include_bytes!("jdk/library/Object2IntArrayMap.class"),
    include_bytes!("jdk/library/Int2ObjectMap.class"),
    include_bytes!("jdk/library/Int2ObjectArrayMap.class"),
    include_bytes!("jdk/library/BigDecimal.class"),
    include_bytes!("jdk/library/ByteBuffer.class"),
    include_bytes!("jdk/library/ByteArrayList.class"),
    include_bytes!("jdk/library/ByteConsumer.class"),
    include_bytes!("jdk/library/IntArrayList.class"),
    include_bytes!("jdk/library/IntConsumer.class"),
    include_bytes!("jdk/library/LongArrayList.class"),
    include_bytes!("jdk/library/LongConsumer.class"),
    include_bytes!("jdk/library/ObjectsOf.class"),
    // `Collections`' singletons, views, `reverse`, `sort` and `addAll` (`mixins::library_calls`).
    include_bytes!("jdk/library/CollectionsOf.class"),
    // `EnumSet` of the JAR's enums (`mixins::enum_sets`).
    include_bytes!("jdk/library/EnumSets.class"),
    include_bytes!("jdk/library/Type.class"),
    // A mod's own threads, run to their end by `start()`, and the latch it waits on.
    include_bytes!("jdk/library/Thread.class"),
    include_bytes!("jdk/library/CountDownLatch.class"),
    // An entity's UUID (see `Holders.uuidOf`).
    include_bytes!("jdk/library/UUID.class"),
    include_bytes!("jdk/library/PriorityQueue.class"),
    include_bytes!("jdk/library/AtomicInteger.class"),
    include_bytes!("jdk/library/AtomicReference.class"),
    include_bytes!("jdk/library/AtomicBoolean.class"),
    include_bytes!("jdk/library/OptionalInt.class"),
    include_bytes!("jdk/library/ConcurrentLinkedDeque.class"),
    include_bytes!("jdk/library/ConcurrentLinkedQueue.class"),
    include_bytes!("jdk/library/ThreadLocalRandom.class"),
    include_bytes!("jdk/library/PriorityQueue$1.class"),
    include_bytes!("jdk/library/ArrayDeque.class"),
    include_bytes!("jdk/library/ArrayDeque$1.class"),
    include_bytes!("jdk/library/ArrayDeque$2.class"),
    include_bytes!("jdk/library/UnmodifiableSet.class"),
    include_bytes!("jdk/library/UnmodifiableSet$1.class"),
    include_bytes!("jdk/library/UnmodifiableMap.class"),
    include_bytes!("jdk/library/ArrayUtils.class"),
    include_bytes!("jdk/library/UnmodifiableList.class"),
    include_bytes!("jdk/library/UnmodifiableList$1.class"),
    include_bytes!("jdk/library/UnmodifiableList$2.class"),
    include_bytes!("jdk/library/Strings.class"),
    include_bytes!("jdk/library/AbstractCollection.class"),
    include_bytes!("jdk/library/AbstractSet.class"),
    include_bytes!("jdk/library/StringUtils.class"),
    include_bytes!("jdk/library/StringJoiner.class"),
    include_bytes!("jdk/library/AbstractQueue.class"),
    include_bytes!("jdk/library/Arrays.class"),
    include_bytes!("jdk/library/Optional.class"),
    include_bytes!("jdk/library/Maps.class"),
    include_bytes!("jdk/library/ExclusionStrategy.class"),
    include_bytes!("jdk/library/FieldAttributes.class"),
    include_bytes!("jdk/library/FieldNamingPolicy.class"),
    include_bytes!("jdk/library/Gson$Context.class"),
    include_bytes!("jdk/library/Gson$Parser.class"),
    include_bytes!("jdk/library/Gson.class"),
    include_bytes!("jdk/library/GsonBuilder.class"),
    include_bytes!("jdk/library/JsonArray.class"),
    include_bytes!("jdk/library/JsonDeserializationContext.class"),
    include_bytes!("jdk/library/JsonDeserializer.class"),
    include_bytes!("jdk/library/JsonElement.class"),
    include_bytes!("jdk/library/JsonNull.class"),
    include_bytes!("jdk/library/JsonObject.class"),
    include_bytes!("jdk/library/JsonParseException.class"),
    include_bytes!("jdk/library/JsonParser.class"),
    include_bytes!("jdk/library/JsonPrimitive.class"),
    include_bytes!("jdk/library/JsonSerializationContext.class"),
    include_bytes!("jdk/library/JsonSerializer.class"),
    include_bytes!("jdk/library/JsonSyntaxException.class"),
    include_bytes!("jdk/library/TypeAdapter.class"),
    include_bytes!("jdk/library/TypeAdapterFactory.class"),
    include_bytes!("jdk/library/TypeToken.class"),
    include_bytes!("jdk/library/ParameterizedType.class"),
    include_bytes!("jdk/library/GsonType.class"),
    include_bytes!("jdk/library/GsonBindings.class"),
    include_bytes!("jdk/library/ObjectIterator.class"),
    include_bytes!("jdk/library/Long2ObjectMap.class"),
    include_bytes!("jdk/library/Long2ObjectMap$Entry.class"),
    include_bytes!("jdk/library/Long2ObjectOpenHashMap.class"),
    include_bytes!("jdk/library/Long2ObjectOpenHashMap$Entry.class"),
    include_bytes!("jdk/library/Long2ObjectMaps.class"),
    include_bytes!("jdk/library/Long2ObjectMaps$Entries.class"),
    include_bytes!("jdk/library/Lists.class"),
    include_bytes!("jdk/library/Lists$ListCursor.class"),
    include_bytes!("jdk/library/SetFromMap.class"),
    include_bytes!("jdk/library/IdentityHashMap.class"),
    include_bytes!("jdk/library/ListStream.class"),
    include_bytes!("jdk/library/Gathered.class"),
    include_bytes!("jdk/library/IntListStream.class"),
    include_bytes!("jdk/library/LongListStream.class"),
    include_bytes!("jdk/library/Memoized.class"),
    include_bytes!("jdk/library/SetsOf.class"),
    include_bytes!("jdk/library/MapsOf.class"),
    include_bytes!("jdk/library/Lock.class"),
    include_bytes!("jdk/library/SystemProperties.class"),
    include_bytes!("jdk/library/DecimalFormat.class"),
    include_bytes!("jdk/library/DecimalFormatSymbols.class"),
    include_bytes!("jdk/library/CharMatcher.class"),
    include_bytes!("jdk/library/CharMatcher$Or.class"),
    include_bytes!("jdk/library/CharMatcher$AnyOf.class"),
    include_bytes!("jdk/library/CharMatcher$LetterOrDigit.class"),
    include_bytes!("jdk/library/Ints.class"),
    include_bytes!("jdk/library/Longs.class"),
    include_bytes!("jdk/library/Floats.class"),
    include_bytes!("jdk/library/Doubles.class"),
    include_bytes!("jdk/library/Enums.class"),
    include_bytes!("jdk/library/ImmutableList.class"),
    include_bytes!("jdk/library/ImmutableList$Builder.class"),
    include_bytes!("jdk/library/ImmutableList$Cursor.class"),
    include_bytes!("jdk/library/ImmutableSet.class"),
    include_bytes!("jdk/library/ImmutableSet$Builder.class"),
    include_bytes!("jdk/library/ImmutableSet$Cursor.class"),
    include_bytes!("jdk/library/Iterators.class"),
    include_bytes!("jdk/library/Iterators$Transformed.class"),
    include_bytes!("jdk/library/ImmutableMap.class"),
    include_bytes!("jdk/library/ImmutableMap$Builder.class"),
    include_bytes!("jdk/library/UnmodifiableIterator.class"),
    include_bytes!("jdk/library/BiMap.class"),
    include_bytes!("jdk/library/HashBiMap.class"),
    include_bytes!("jdk/library/Table.class"),
    include_bytes!("jdk/library/HashBasedTable.class"),
    include_bytes!("jdk/library/Multimap.class"),
    include_bytes!("jdk/library/ArrayListMultimap.class"),
    include_bytes!("jdk/library/GuavaLists.class"),
    include_bytes!("jdk/library/GuavaSets.class"),
    include_bytes!("jdk/library/GuavaFunction.class"),
    include_bytes!("jdk/library/ThreadFactoryBuilder.class"),
    include_bytes!("jdk/library/CacheLoader.class"),
    include_bytes!("jdk/library/LoadingCache.class"),
    include_bytes!("jdk/library/CacheBuilder.class"),
    include_bytes!("jdk/library/CacheBuilder$Cache.class"),
    include_bytes!("jdk/library/Splitter.class"),
    include_bytes!("jdk/library/Color.class"),
    include_bytes!("jdk/library/Vector3f.class"),
    include_bytes!("jdk/library/Vector4f.class"),
    include_bytes!("jdk/library/LowerCaseEnumTypeAdapterFactory.class"),
    include_bytes!("jdk/library/LowerCaseEnumTypeAdapterFactory$EnumAdapter.class"),
];
/// The frontend's `java.io` streams over the host's `HostFiles`, for a JAR that builds its own:
/// `uses_streams` says when.
const STREAM_MODELS: [&[u8]; 20] = [
    include_bytes!("jdk/library/PrintWriter.class"),
    include_bytes!("jdk/library/Reader.class"),
    include_bytes!("jdk/library/BufferedReader.class"),
    include_bytes!("jdk/library/InputStreamReader.class"),
    include_bytes!("jdk/library/InputStream.class"),
    include_bytes!("jdk/library/FileInputStream.class"),
    include_bytes!("jdk/library/PushbackInputStream.class"),
    include_bytes!("jdk/library/Writer.class"),
    include_bytes!("jdk/library/BufferedWriter.class"),
    include_bytes!("jdk/library/OutputStreamWriter.class"),
    include_bytes!("jdk/library/OutputStream.class"),
    include_bytes!("jdk/library/FileOutputStream.class"),
    include_bytes!("jdk/library/FileReader.class"),
    include_bytes!("jdk/library/FileWriter.class"),
    include_bytes!("jdk/library/StringWriter.class"),
    include_bytes!("jdk/library/IOUtils.class"),
    include_bytes!("jdk/library/ZipEntry.class"),
    include_bytes!("jdk/library/ZipInputStream.class"),
    include_bytes!("jdk/library/HostInputStream.class"),
    include_bytes!("jdk/library/HostStreams.class"),
];

/// Fabric API's array-backed events, for a JAR that defines its own (`mixins::array_events`).
const ARRAY_EVENT: &[u8] = include_bytes!("jdk/library/ArrayEvent.class");
/// Minecraft's `SavedData` and `SavedDataType`, and their storage (`mixins::saved_data`).
const SAVED_DATA_MODELS: [&[u8]; 3] = [
    include_bytes!("jdk/library/SavedData.class"),
    include_bytes!("jdk/library/SavedDataType.class"),
    include_bytes!("jdk/library/SavedDataStore.class"),
];
/// The codecs of Minecraft's own types and Netty's buffer, for the mods of a version whose
/// `StreamCodec` is a library of the group (`mixins::minecraft_codecs`).
const CODEC_MODELS: [&[u8]; 79] = [
    include_bytes!("jdk/codecs/BeehiveBlockEntity.class"),
    include_bytes!("jdk/codecs/EntityType.class"),
    include_bytes!("jdk/codecs/MultifaceBlock.class"),
    include_bytes!("jdk/codecs/CampfireBlock.class"),
    include_bytes!("jdk/codecs/CandleBlock.class"),
    include_bytes!("jdk/codecs/CandleCakeBlock.class"),
    include_bytes!("jdk/codecs/BlockState.class"),
    include_bytes!("jdk/codecs/SignBlockEntity.class"),
    include_bytes!("jdk/codecs/StructureManager.class"),
    include_bytes!("jdk/codecs/ChunkAccess.class"),
    include_bytes!("jdk/codecs/PoiManager.class"),
    include_bytes!("jdk/codecs/PoiRecord.class"),
    include_bytes!("jdk/codecs/HolderSet_Named.class"),
    include_bytes!("jdk/codecs/Ingredient.class"),
    include_bytes!("jdk/codecs/Inventory.class"),
    include_bytes!("jdk/codecs/Menus$1.class"),
    include_bytes!("jdk/codecs/Riders.class"),
    include_bytes!("jdk/codecs/LootTable.class"),
    include_bytes!("jdk/codecs/Containers.class"),
    include_bytes!("jdk/codecs/Menus.class"),
    include_bytes!("jdk/codecs/Menus$Told.class"),
    include_bytes!("jdk/codecs/RecipeManager.class"),
    include_bytes!("jdk/codecs/SinglePoolElement.class"),
    include_bytes!("jdk/codecs/LegacySinglePoolElement.class"),
    include_bytes!("jdk/codecs/PlacementUtils.class"),
    include_bytes!("jdk/codecs/ItemStackComponentizationFix.class"),
    include_bytes!("jdk/codecs/DataFix.class"),
    include_bytes!("jdk/codecs/DataFixerBuilder.class"),
    include_bytes!("jdk/codecs/DataFixerBuilder$Result.class"),
    include_bytes!("jdk/codecs/Schema.class"),
    include_bytes!("jdk/codecs/References.class"),
    include_bytes!("jdk/codecs/References$Name.class"),
    include_bytes!("jdk/codecs/NonNullList.class"),
    include_bytes!("jdk/codecs/EnchantmentHelper.class"),
    include_bytes!("jdk/codecs/DebugPackets.class"),
    include_bytes!("jdk/codecs/PowderSnowBlock.class"),
    include_bytes!("jdk/codecs/Equipable.class"),
    include_bytes!("jdk/codecs/PlayerTeam.class"),
    include_bytes!("jdk/codecs/ArrayDeque.class"),
    include_bytes!("jdk/codecs/MemUtil.class"),
    include_bytes!("jdk/codecs/Options.class"),
    include_bytes!("jdk/codecs/Runtime.class"),
    include_bytes!("jdk/codecs/System.class"),
    include_bytes!("jdk/codecs/MutableInt.class"),
    include_bytes!("jdk/codecs/MutableLong.class"),
    include_bytes!("jdk/codecs/MutableObject.class"),
    include_bytes!("jdk/codecs/ObjectUtils.class"),
    include_bytes!("jdk/codecs/Validate.class"),
    include_bytes!("jdk/codecs/ArgumentType.class"),
    include_bytes!("jdk/codecs/Block.class"),
    include_bytes!("jdk/codecs/BlockPos.class"),
    include_bytes!("jdk/codecs/ByteBuf.class"),
    include_bytes!("jdk/codecs/ClientboundCustomPayloadPacket.class"),
    include_bytes!("jdk/codecs/CompoundTag.class"),
    include_bytes!("jdk/codecs/DyeColor.class"),
    include_bytes!("jdk/codecs/Entities$Tracker.class"),
    include_bytes!("jdk/codecs/Entities.class"),
    include_bytes!("jdk/codecs/ExtraCodecs$1.class"),
    include_bytes!("jdk/codecs/ExtraCodecs.class"),
    include_bytes!("jdk/codecs/FriendlyByteBuf.class"),
    include_bytes!("jdk/codecs/HolderLookup_Provider.class"),
    include_bytes!("jdk/codecs/HostCodec.class"),
    include_bytes!("jdk/codecs/HostStreamCodec.class"),
    include_bytes!("jdk/codecs/Level.class"),
    include_bytes!("jdk/codecs/ListTag.class"),
    include_bytes!("jdk/codecs/MinMaxBounds_Doubles.class"),
    include_bytes!("jdk/codecs/NbtUtils.class"),
    include_bytes!("jdk/codecs/NumericTag.class"),
    include_bytes!("jdk/codecs/Packets.class"),
    include_bytes!("jdk/codecs/Payloads.class"),
    include_bytes!("jdk/codecs/ProfilerFiller.class"),
    include_bytes!("jdk/codecs/Registry.class"),
    include_bytes!("jdk/codecs/ResourceLocation.class"),
    include_bytes!("jdk/codecs/ServerChunkCache.class"),
    include_bytes!("jdk/codecs/StringRepresentable.class"),
    include_bytes!("jdk/codecs/TagKey.class"),
    include_bytes!("jdk/codecs/Unpooled.class"),
    include_bytes!("jdk/codecs/Utf8String.class"),
    include_bytes!("jdk/codecs/Util.class"),
];
const CODEC_MARKER: &str = "net/minecraft/network/codec/StreamCodec";
/// `Character.isWhitespace` and `String.join` (`mixins::char_calls`).
const CHARS: &[u8] = include_bytes!("jdk/library/Chars.class");
/// The boxes of parsed strings (`mixins::parsed_boxes`).
const PARSED: &[u8] = include_bytes!("jdk/library/Parsed.class");
/// The module's stream over a server's holder set (`mixins::holder_streams`).
const HOLDERS: &[u8] = include_bytes!("jdk/library/Holders.class");
const COLLECTIVE_GLOBALS: &[u8] = include_bytes!("jdk/library/CollectiveGlobals.class");
/// A directory's entries, for a JAR that lists one (`mixins::directory_streams`).
const DIRECTORY_LISTING: &[u8] = include_bytes!("jdk/library/DirectoryListing.class");
/// The frontend's regex matcher, for a JAR that uses `java.util.regex` (`mixins::regex_calls`).
const REGEX_MODELS: [&[u8]; 4] = [
    include_bytes!("jdk/library/Regex.class"),
    include_bytes!("jdk/library/RegexMatcher.class"),
    include_bytes!("jdk/library/RegexMatcher$Frame.class"),
    include_bytes!("jdk/library/RegexNode.class"),
];
/// `Class.cast` and `isInstance`, for a JAR that calls them (`mixins::class_casts`).
const CLASSES: &[u8] = include_bytes!("jdk/library/Classes.class");
/// `jdk/pumpkin/library/Formats.java`, for a JAR that calls `String.format`
/// (`mixins::string_formats`).
const FORMATS: &[u8] = include_bytes!("jdk/library/Formats.class");
/// `jdk/pumpkin/library/LinkedHashSetBase.java`, for a JAR whose set extends `LinkedHashSet`
/// (`mixins::collection_bases`).
const LINKED_HASH_SET_BASE: &[u8] = include_bytes!("jdk/library/LinkedHashSetBase.class");
/// `jdk/pumpkin/library/LinkedListBase.java`, for a JAR whose list extends `LinkedList`.
const LINKED_LIST_BASE: &[u8] = include_bytes!("jdk/library/LinkedListBase.class");
/// `jdk/pumpkin/library/HashMapBase.java`, for a JAR whose map extends `HashMap`.
const HASH_MAP_BASE: &[u8] = include_bytes!("jdk/library/HashMapBase.class");
/// NeoForge's config enums, for a JAR that defines one (`mixins::config_enums`).
const CONFIG_ENUMS: &[u8] = include_bytes!("jdk/library/ConfigEnums.class");
const INERT_EXECUTOR: &[u8] = include_bytes!("jdk/library/InertExecutor.class");

/// Whether the JAR opens a file stream or extends a `java.io` stream, which the server's file
/// objects do not serve: it then gets the frontend's streams.
fn uses_streams(parsed: &[ClassFile<'_>]) -> bool {
    const OPENED: [&str; 6] = [
        "java/io/FileInputStream",
        "java/io/FileOutputStream",
        "java/io/InputStreamReader",
        "java/io/OutputStreamWriter",
        "java/io/StringWriter",
        "java/util/zip/ZipInputStream",
    ];
    const EXTENDED: [&str; 5] = [
        "java/io/Reader",
        "java/io/Writer",
        "java/io/InputStream",
        "java/io/OutputStream",
        "java/util/zip/ZipInputStream",
    ];
    parsed.iter().any(|class| {
        class
            .super_class
            .as_deref()
            .is_some_and(|parent| EXTENDED.contains(&parent))
            || class.methods.iter().any(|method| {
                unique_code_body(method)
                    .ok()
                    .and_then(|body| body.bytecode.as_ref())
                    .is_some_and(|code| {
                        code.opcodes.iter().any(|(_, opcode)| match opcode {
                            Opcode::New(name) => OPENED.contains(&name.as_ref()),
                            Opcode::Invokestatic(call)
                            | Opcode::Invokeinterface(call, _)
                            | Opcode::Invokevirtual(call) => match call.class_name.as_ref() {
                                "net/minecraft/server/packs/resources/ResourceManager" => true,
                                // Not to register a built-in pack, which opens no resource.
                                "net/fabricmc/fabric/api/resource/ResourceManagerHelper" => {
                                    call.name_and_type.name != "registerBuiltinResourcePack"
                                }
                                _ => false,
                            },
                            _ => false,
                        })
                    })
            })
    })
}

/// Models for Minecraft's own classes: the JDK's that a mod also gets, a logger that drops its
/// messages and two commons-lang3 helpers. A mod keeps the server's logger, which writes them.
const MINECRAFT_MODELS: [&[u8]; 36] = [
    include_bytes!("jdk/library/AbstractQueue.class"),
    include_bytes!("jdk/library/Arrays.class"),
    include_bytes!("jdk/library/Optional.class"),
    include_bytes!("jdk/library/IdentityHashMap.class"),
    include_bytes!("jdk/library/Logger.class"),
    include_bytes!("jdk/library/LogUtils.class"),
    include_bytes!("jdk/library/LogUtils$Dropped.class"),
    include_bytes!("jdk/library/LoggerFactory.class"),
    include_bytes!("jdk/library/StringUtils.class"),
    include_bytes!("jdk/library/NumberUtils.class"),
    include_bytes!("jdk/library/SetsOf.class"),
    include_bytes!("jdk/library/MapsOf.class"),
    include_bytes!("jdk/library/SystemProperties.class"),
    include_bytes!("jdk/library/HashInterner.class"),
    include_bytes!("jdk/library/AbstractCollection.class"),
    include_bytes!("jdk/library/ResourceLeakDetector.class"),
    include_bytes!("jdk/library/ResourceLeakDetector$Level.class"),
    include_bytes!("jdk/library/Duration.class"),
    include_bytes!("jdk/library/Lock.class"),
    include_bytes!("jdk/library/UUID.class"),
    include_bytes!("jdk/library/ThreadLocal.class"),
    include_bytes!("jdk/library/ThreadLocal$Supplied.class"),
    include_bytes!("jdk/library/AtomicInteger.class"),
    include_bytes!("jdk/library/AtomicReference.class"),
    include_bytes!("jdk/library/AtomicBoolean.class"),
    include_bytes!("jdk/library/OptionalInt.class"),
    include_bytes!("jdk/library/ConcurrentLinkedDeque.class"),
    include_bytes!("jdk/library/ConcurrentLinkedQueue.class"),
    include_bytes!("jdk/library/ThreadLocalRandom.class"),
    include_bytes!("jdk/library/DecimalFormat.class"),
    include_bytes!("jdk/library/DecimalFormatSymbols.class"),
    include_bytes!("jdk/library/CharMatcher.class"),
    include_bytes!("jdk/library/CharMatcher$Or.class"),
    include_bytes!("jdk/library/CharMatcher$AnyOf.class"),
    include_bytes!("jdk/library/CharMatcher$LetterOrDigit.class"),
    include_bytes!("jdk/library/Enums.class"),
];
/// The superinterfaces of the JDK's collection and function interfaces, which no JAR defines.
const JDK_SUPERINTERFACES: [(&str, &[&str]); 15] = [
    ("java/util/function/UnaryOperator", &["java/util/function/Function"]),
    ("java/util/function/BinaryOperator", &["java/util/function/BiFunction"]),
    ("java/util/Collection", &["java/lang/Iterable"]),
    ("java/util/ListIterator", &["java/util/Iterator"]),
    ("java/util/SequencedCollection", &["java/util/Collection"]),
    ("java/util/List", &["java/util/SequencedCollection"]),
    ("java/util/Set", &["java/util/Collection"]),
    (
        "java/util/SequencedSet",
        &["java/util/SequencedCollection", "java/util/Set"],
    ),
    (
        "java/util/SortedSet",
        &["java/util/Set", "java/util/SequencedSet"],
    ),
    ("java/util/NavigableSet", &["java/util/SortedSet"]),
    ("java/util/Queue", &["java/util/Collection"]),
    (
        "java/util/Deque",
        &["java/util/Queue", "java/util/SequencedCollection"],
    ),
    ("java/util/SequencedMap", &["java/util/Map"]),
    ("java/util/SortedMap", &["java/util/SequencedMap"]),
    ("java/util/NavigableMap", &["java/util/SortedMap"]),
];
/// A class only Minecraft's own JAR has, and no mod compiles with itself (`remap::official`):
/// compiling it, no library model joins.
const MINECRAFT_MARKER: &str = "net/minecraft/server/MinecraftServer";
/// The class each `@WrapOperation` copies: see `mixins::weave`.
const OPERATION_TEMPLATE: &[u8] = include_bytes!("jdk/mixin/OperationTemplate.class");
/// HotSpot's x86_64 `Math` stubs, made by `benchmarks/general_aot/hotspot/translate.py`.
const LIBM: &str = include_str!("general_libm.S");

/// The C compiler's options for the module. No fused multiply-add: fdlibm's results depend on
/// each rounding.
pub const LINK_OPTIONS: [&str; 5] = [
    "-shared",
    "-fPIC",
    "-O2",
    "-ffp-contract=off",
    "-Wl,-z,defs",
];

/// What the general compiler is made of, for the module cache's identity: its sources, the
/// C runtime, HotSpot's routines and the JDK classes it embeds.
/// Every class model the frontend compiles into a module: part of a module's identity, as the
/// compiler's sources are, so a changed model (a method added to `Writer`) gives a new module.
pub fn model_bytes() -> impl Iterator<Item = &'static [u8]> {
    [ENUM_CLASS, RECORD_CLASS, ARRAY_EVENT, CHARS, PARSED, HOLDERS, COLLECTIVE_GLOBALS, DIRECTORY_LISTING, CLASSES, FORMATS]
        .into_iter()
        .chain([LINKED_HASH_SET_BASE, LINKED_LIST_BASE, CONFIG_ENUMS, INERT_EXECUTOR, OPERATION_TEMPLATE])
        .chain(MIXIN_CLASSES)
        .chain(LIBRARY_MODELS)
        .chain(STREAM_MODELS)
        .chain(SAVED_DATA_MODELS)
        .chain(CODEC_MODELS)
        .chain(REGEX_MODELS)
        .chain(MINECRAFT_MODELS)
}

pub const COMPILER_SOURCES: [&[u8]; 22] = [
    include_bytes!("general.rs"),
    include_bytes!("general_boxes.rs"),
    include_bytes!("general_collections.rs"),
    include_bytes!("general_exceptions.rs"),
    include_bytes!("general_host.rs"),
    include_bytes!("general_library.rs"),
    include_bytes!("general_maps.rs"),
    include_bytes!("general_objects.rs"),
    include_bytes!("general_records.rs"),
    include_bytes!("general_strings.rs"),
    include_bytes!("general_harness.rs"),
    include_bytes!("general_runtime.c"),
    include_bytes!("general_libm.S"),
    include_bytes!("jdk/Enum.class"),
    include_bytes!("jdk/Record.class"),
    include_bytes!("jdk/mixin/CallbackInfo.class"),
    include_bytes!("jdk/mixin/CallbackInfoReturnable.class"),
    include_bytes!("jdk/mixin/OperationTemplate.class"),
    include_bytes!("general_mixins.rs"),
    include_bytes!("native.rs"),
    include_bytes!("bytecode.rs"),
    include_bytes!("../../Cargo.lock"),
];

/// Links a general module's object, with the runtime routines, into a shared library.
pub fn link_module(object: &std::path::Path, library: &std::path::Path) -> Result<()> {
    let runtime = object.with_file_name("runtime.c");
    std::fs::write(&runtime, RUNTIME)?;
    let libm = object.with_file_name("libm.S");
    std::fs::write(&libm, LIBM)?;
    let status = std::process::Command::new("cc")
        .args(LINK_OPTIONS)
        .arg("-o")
        .arg(library)
        .arg(object)
        .arg(&runtime)
        .args(cfg!(target_arch = "x86_64").then_some(&libm))
        .arg("-lm")
        .status()?;
    if !status.success() {
        return Err(format!("No se pudo enlazar el módulo AOT general ({status})").into());
    }
    Ok(())
}

/// Compiles every eligible static primitive method of the classes in a JAR into one object.
pub fn compile_jar(jar: &std::path::Path) -> Result<Compiled> {
    compile_jars(jar, &[])
}

/// The classes of a JAR by name, without those already in `seen`.
fn jar_classes(
    jar: &std::path::Path,
    seen: &mut BTreeSet<String>,
    classes: &mut Vec<Vec<u8>>,
) -> Result<()> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name().to_owned();
        let Some(class) = name.strip_suffix(".class") else {
            continue;
        };
        if name.starts_with("META-INF/") || !seen.insert(class.to_owned()) {
            continue;
        }
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut bytes)?;
        classes.push(bytes);
    }
    Ok(())
}

/// Compiles a JAR with its libraries: their classes resolve calls and fields, and only the
/// JAR's own methods are exported. A class of the JAR wins over a library's of the same name.
pub fn compile_jars(jar: &std::path::Path, libraries: &[&std::path::Path]) -> Result<Compiled> {
    let mut seen = BTreeSet::new();
    let mut classes = Vec::new();
    jar_classes(jar, &mut seen, &mut classes)?;
    let own = seen.clone();
    for library in libraries {
        jar_classes(library, &mut seen, &mut classes)?;
    }
    // Each JAR's mixin configurations name classes of that JAR.
    let mut mixin_classes = Vec::new();
    for path in std::iter::once(jar).chain(libraries.iter().copied()) {
        mixin_classes.extend(mixins::configured(&jar_resources(path)?, None));
    }
    let entrypoints = jar_entrypoints(std::iter::once(jar))?;
    compile_woven(&classes, Some(&own), &mixin_classes, &entrypoints, None)
}

/// Compiles JARs that run together as one module, as a mod and the code mods it depends on:
/// all their classes are its own, so each one's methods are exported and their statics shared.
/// `fml`: the JARs are NeoForge or Forge mods, whose entry points are their `@Mod` classes.
pub fn compile_group(jars: &[&std::path::Path], fml: Option<mixins::Fml>) -> Result<Compiled> {
    let neoforge = fml.is_some();
    let mut seen = BTreeSet::new();
    let mut classes = Vec::new();
    let mut mixin_classes = Vec::new();
    // The classes of the mods' own JARs; a library JAR (no initializers, no mixins), as those a
    // Fabric mod nests, adds only what they reach.
    let mut mod_classes = Vec::new();
    let mut libraries = false;
    for jar in jars {
        let first = classes.len();
        jar_classes(jar, &mut seen, &mut classes)?;
        let own_parsed: Vec<ClassFile<'_>> = classes[first..]
            .iter()
            .filter_map(|bytes| cafebabe::parse_class(bytes).ok())
            .collect();
        let configured = mixins::skipping_injections(mixins::configured(&jar_resources(jar)?, fml), &own_parsed);
        drop(own_parsed);
        let library = fml.is_none()
            && configured.is_empty()
            && super::inert_fabric::fabric_initializers(jar).is_ok_and(|found| found.is_empty());
        if library {
            libraries = true;
        } else {
            mod_classes.extend(
                classes[first..]
                    .iter()
                    .filter_map(|bytes| Some(cafebabe::parse_class(bytes).ok()?.this_class.to_string())),
            );
        }
        mixin_classes.extend(configured);
    }
    if fml.is_none() && seen.contains(CODEC_MARKER) {
        for bytes in CODEC_MODELS {
            let name = cafebabe::parse_class(bytes)?.this_class.to_string();
            let brought = !seen.insert(name.clone());
            if brought && name == "kotlin/collections/ArrayDeque" {
                classes.retain(|class| cafebabe::parse_class(class).is_ok_and(|class| *class.this_class != *name));
            } else if brought {
                continue;
            }
            classes.push(bytes.to_vec());
            mod_classes.push(name);
        }
    }
    if libraries && !mod_classes.is_empty() {
        // Compiled with Minecraft's classes, a mod's client code is kept only where the rest names it.
        if seen.contains(CODEC_MARKER) {
            let client: BTreeSet<String> = classes.iter().filter_map(|bytes| client_code(bytes)).collect();
            mod_classes.retain(|name| !client.contains(name));
        }
        (classes, seen) = loaded_classes(classes, &mod_classes, None)?;
    }
    // The server's scripting API stays the server's, though a library JAR brings it.
    if fml.is_none() {
        classes.retain(|bytes| {
            cafebabe::parse_class(bytes)
                .map_or(true, |class| !class.this_class.starts_with(host::SERVER_SCRIPTING))
        });
        seen.retain(|name| !name.starts_with(host::SERVER_SCRIPTING));
    }
    if neoforge {
        let mut roots = mixin_classes.clone();
        for jar in jars {
            roots.extend(jar_services(jar)?);
            // A plugin's classes are those its `main` class reaches.
            if fml == Some(mixins::Fml::Bukkit) {
                roots.push(super::bukkit::PluginDescriptor::read(jar)?.main);
            }
        }
        (classes, seen) = loaded_classes(classes, &roots, Some(fml.unwrap_or(mixins::Fml::NeoForge)))?;
    }
    let entrypoints = if neoforge {
        BTreeSet::new()
    } else {
        jar_entrypoints(jars.iter().copied())?
    };
    compile_woven(&classes, Some(&seen.clone()), &mixin_classes, &entrypoints, fml)
}

/// The classes the JVM would load: those the `@Mod` classes and `roots` reach through the
/// names their constant pools and strings hold. A multi-loader JAR also carries its code for
/// Fabric and Forge, which NeoForge never loads and which calls those loaders' libraries.
/// shortcut: a name is any run of identifier characters, so this keeps more than the JVM
/// loads; upgrade to the constant pool's class entries if that keeps a class that breaks.
fn loaded_classes(
    classes: Vec<Vec<u8>>,
    roots: &[String],
    fml: Option<mixins::Fml>,
) -> Result<(Vec<Vec<u8>>, BTreeSet<String>)> {
    let parsed: Vec<_> = classes
        .iter()
        .filter_map(|bytes| cafebabe::parse_class(bytes).ok())
        .collect();
    let named: HashMap<String, usize> = classes
        .iter()
        .enumerate()
        .filter_map(|(index, bytes)| Some((cafebabe::parse_class(bytes).ok()?.this_class.to_string(), index)))
        .collect();
    let mut pending: Vec<String> = fml
        .map(|fml| mixins::neoforge_mods(&parsed, fml))
        .unwrap_or_default()
        .into_iter()
        .map(|module| module.class)
        .chain(roots.iter().map(|name| name.replace('.', "/")))
        .collect();
    drop(parsed);
    let with_minecraft = fml.is_none() && named.contains_key(CODEC_MARKER);
    // Client code a class of the server is built on runs with it, as a chest's animation state.
    let mut built_on = BTreeSet::new();
    if with_minecraft {
        let parents: HashMap<String, String> = classes
            .iter()
            .filter_map(|bytes| cafebabe::parse_class(bytes).ok())
            .filter_map(|class| Some((class.this_class.to_string(), class.super_class?.to_string())))
            .collect();
        for start in parents.keys().filter(|name| !name.contains("/client/")) {
            built_on.extend(std::iter::successors(parents.get(start), |name| parents.get(*name)).filter(|name| name.contains("/client/")).cloned());
        }
    }
    let mut kept: BTreeMap<String, usize> = BTreeMap::new();
    let word = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$' | b'/' | b'.');
    while let Some(name) = pending.pop() {
        let Some(&index) = named.get(&name) else { continue };
        // A class built on the client's would not load on a dedicated server: the mods keep it
        // behind a check of the side, and the server never reaches it.
        if client_only(&classes[index]) {
            continue;
        }
        let runs = built_on.contains(&name);
        if kept.insert(name, index).is_some() {
            continue;
        }
        // Client code the server can name but not run brings only what it is built on.
        if with_minecraft && !runs && client_code(&classes[index]).is_some() {
            let class = cafebabe::parse_class(&classes[index])?;
            pending.extend(class.super_class.iter().chain(&class.interfaces).map(ToString::to_string));
            continue;
        }
        for run in classes[index].split(|byte| !word(byte)).filter(|run| run.len() > 2) {
            // A UTF-8 entry's two length bytes and a descriptor's `L` may lead the name.
            for skip in 0..run.len().min(4) {
                let candidate = String::from_utf8_lossy(&run[skip..]).replace('.', "/");
                if named.contains_key(&candidate) && !kept.contains_key(&candidate) {
                    pending.push(candidate);
                }
            }
        }
    }
    let indices: BTreeSet<usize> = kept.values().copied().collect();
    let seen = kept.into_keys().collect();
    let classes = classes
        .into_iter()
        .enumerate()
        .filter_map(|(index, bytes)| indices.contains(&index).then_some(bytes))
        .collect();
    Ok((classes, seen))
}

/// Whether a class extends or implements one of Minecraft's client or renderer, which a
/// dedicated server does not have: it cannot load. A class that only calls the client loads,
/// and fails only if that code runs.
fn client_only(bytes: &[u8]) -> bool {
    let client = |name: &str| name.starts_with("net/minecraft/client/") || name.starts_with("com/mojang/blaze3d/");
    cafebabe::parse_class(bytes).is_ok_and(|class| {
        class.super_class.as_deref().is_some_and(client)
            || class.interfaces.iter().any(|interface| client(interface))
    })
}

/// The name of a class of a mod's client package that uses Minecraft's client or renderer.
fn client_code(bytes: &[u8]) -> Option<String> {
    let name = cafebabe::parse_class(bytes).ok()?.this_class.to_string();
    let names = |wanted: &str| bytes.windows(wanted.len()).any(|window| window == wanted.as_bytes());
    (name.contains("/client/")
        && !name.starts_with("net/minecraft/")
        && (names("net/minecraft/client/") || names("com/mojang/blaze3d/")))
    .then_some(name)
}

/// The classes a JAR's `META-INF/services` files name, which `ServiceLoader` loads.
fn jar_services(jar: &std::path::Path) -> Result<Vec<String>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
    let mut found = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        if !entry.name().starts_with("META-INF/services/") || entry.is_dir() {
            continue;
        }
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut entry, &mut text).is_ok() {
            found.extend(
                text.lines()
                    .map(|line| line.split('#').next().unwrap_or_default().trim())
                    .filter(|line| !line.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    Ok(found)
}

/// The `main` initializers the JARs' `fabric.mod.json` declare; none for a JAR without one.
fn jar_entrypoints<'p>(
    jars: impl Iterator<Item = &'p std::path::Path>,
) -> Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for jar in jars {
        if let Ok(initializers) = super::inert_fabric::fabric_initializers(jar) {
            found.extend(initializers);
        }
    }
    Ok(found)
}

pub use mixins::{
    BUKKIT_PRIORITIES, ENTRY_RUNNER, Fml, EVENT_PRIORITIES, FEATURE_PLACER, FEATURE_PLACER_DESCRIPTOR,
    NEOFORGE_RUNNER_DESCRIPTOR, NeoForgeMod, SUPPLIER_GETTER, SUPPLIER_GETTER_DESCRIPTOR,
    ServerInjection, Subscriber,
};

fn parsed_jar(jar: &std::path::Path, read: impl FnOnce(&[ClassFile<'_>]) -> Result<()>) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut classes = Vec::new();
    jar_classes(jar, &mut seen, &mut classes)?;
    let parsed: Vec<ClassFile<'_>> = classes
        .iter()
        .filter_map(|bytes| cafebabe::parse_class(bytes).ok())
        .collect();
    read(&parsed)
}

/// The NeoForge `@Mod` classes of a JAR the server runs, with their mod ids.
pub fn neoforge_mods(jar: &std::path::Path, fml: mixins::Fml) -> Result<Vec<NeoForgeMod>> {
    let mut found = Vec::new();
    parsed_jar(jar, |parsed| {
        found = mixins::neoforge_mods(parsed, fml);
        Ok(())
    })?;
    Ok(found)
}

/// The `@SubscribeEvent` methods of a JAR, which its `IEventBus.register` calls name.
pub fn neoforge_subscribers(jar: &std::path::Path) -> Result<Vec<Subscriber>> {
    let mut found = Vec::new();
    parsed_jar(jar, |parsed| {
        found = mixins::subscribers(parsed);
        Ok(())
    })?;
    Ok(found)
}

/// The injections of a mod's mixins into Minecraft's classes, which the server runs at its
/// hooks: see `mixins::server_injections`.
/// `neoforge`: the JAR runs as a NeoForge mod, whose mixins its `neoforge.mods.toml` names.
pub fn server_injections(jar: &std::path::Path, fml: Option<mixins::Fml>) -> Result<Vec<ServerInjection>> {
    let mut seen = BTreeSet::new();
    let mut classes = Vec::new();
    jar_classes(jar, &mut seen, &mut classes)?;
    let mut parsed: Vec<ClassFile<'_>> = classes
        .iter()
        .filter_map(|bytes| cafebabe::parse_class(bytes).ok())
        .collect();
    mixins::drop_unhooked(&mut parsed);
    let configured = mixins::configured(&jar_resources(jar)?, fml);
    let inert: Vec<&str> = configured
        .iter()
        .filter(|name| mixins::without_hook(name))
        .map(|name| name.rsplit('/').next().unwrap_or_default())
        .collect();
    if !inert.is_empty() {
        println!("{}: mixins sin efecto en este servidor: {}", jar.display(), inert.join(", "));
    }
    let configured = mixins::skipping_injections(configured, &parsed);
    // A mod of an older version is compiled with some of its Minecraft's classes, which take
    // its mixins as the mod's own do.
    let older = jar.parent().is_some_and(|parent| parent.ends_with(".aot-cache/remapped"));
    Ok(mixins::server_injections(&parsed, &configured, &|name| {
        seen.contains(name) || older && crate::remap::official::compiled(name)
    })?)
}

const WIRE: &str = "net/minecraft/world/level/block/RedstoneWireBlock";
const LEVEL: &str = "net/minecraft/server/level/ServerLevel";
const UPDATE_POWER: &str = "INVOKE net/minecraft/world/level/block/RedstoneWireBlock.updatePowerStrength(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/redstone/Orientation;Z)V";
const CALLBACK: &str = "Lorg/spongepowered/asm/mixin/injection/callback/CallbackInfo;";
const RETURNABLE: &str = "Lorg/spongepowered/asm/mixin/injection/callback/CallbackInfoReturnable;";

/// The injection points Pumpkin's host has a hook for: the target, the method, the point, the
/// parameters vanilla passes the handler and whether its callback is a `CallbackInfoReturnable`.
/// `ExperimentalRedstoneUtils.initialOrientation` is never reached: without the redstone
/// experiments, which Pumpkin lacks, vanilla's orientations are `null`.
pub const SERVER_HOOKS: [(&str, &str, &str, &str, bool); 34] = [
    // Brewing (see the patch `mod-brewing`): a wrapped call's handler gets its arguments, the
    // operation and, as `@Local`, the ticking method's.
    (
        "net/minecraft/world/level/block/entity/BrewingStandBlockEntity",
        "serverTick",
        "WRAP net/minecraft/world/level/block/entity/BrewingStandBlockEntity.doBrew(Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/core/NonNullList;)V",
        "Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/core/NonNullList;Lcom/llamalad7/mixinextras/injector/wrapoperation/Operation;)V",
        false,
    ),
    (
        "net/minecraft/world/level/block/entity/BrewingStandBlockEntity",
        "serverTick",
        "WRAP net/minecraft/world/level/block/entity/BrewingStandBlockEntity.isBrewable(Lnet/minecraft/world/item/alchemy/PotionBrewing;Lnet/minecraft/core/NonNullList;)Z",
        "Lnet/minecraft/world/item/alchemy/PotionBrewing;Lnet/minecraft/core/NonNullList;Lcom/llamalad7/mixinextras/injector/wrapoperation/Operation;Lnet/minecraft/world/level/Level;)Z",
        false,
    ),
    (
        "net/minecraft/world/inventory/BrewingStandMenu$IngredientsSlot",
        "mayPlace",
        "HEAD",
        "Lnet/minecraft/world/item/ItemStack;",
        true,
    ),
    (
        "net/minecraft/world/inventory/BrewingStandMenu$PotionSlot",
        "mayPlace",
        "HEAD",
        "Lnet/minecraft/world/item/ItemStack;",
        true,
    ),
    // Items, item entities, players, neighbor updates and chunk data (see the patch
    // `fabric-forgeendertech-hooks`): each handler runs where vanilla runs its target.
    ("net/minecraft/util/Util", "shutdownExecutors", "HEAD", "", false),
    ("net/minecraft/world/entity/item/ItemEntity", "tick", "HEAD", "", false),
    ("net/minecraft/server/level/ServerPlayer", "tick", "TAIL", "", false),
    (
        "net/minecraft/world/entity/player/Player",
        "respawnEntityOnShoulder",
        "INVOKE net/minecraft/world/entity/EntityType.create(Lnet/minecraft/nbt/CompoundTag;Lnet/minecraft/world/level/Level;)Ljava/util/Optional;",
        "Lnet/minecraft/nbt/CompoundTag;",
        false,
    ),
    (
        "net/minecraft/server/level/ServerPlayer",
        "drop",
        "RETURN",
        "Lnet/minecraft/world/item/ItemStack;ZLnet/minecraft/util/Prediction;",
        true,
    ),
    (
        "net/minecraft/world/item/ItemStack",
        "finishUsingItem",
        "HEAD",
        "Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/LivingEntity;",
        true,
    ),
    (
        "net/minecraft/world/item/ItemStack",
        "inventoryTick",
        "HEAD",
        "Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/Entity;Lnet/minecraft/world/entity/EquipmentSlot;",
        false,
    ),
    (
        "net/minecraft/world/item/ItemStack",
        "isValidRepairItem",
        "HEAD",
        "Lnet/minecraft/world/item/ItemStack;",
        true,
    ),
    // Run once per item at start: what it sets depends on the item alone.
    (
        "net/minecraft/world/item/ItemStack",
        "<init>",
        "TAIL",
        "Lnet/minecraft/core/Holder;ILnet/minecraft/core/component/PatchedDataComponentMap;",
        false,
    ),
    (
        "net/minecraft/world/level/redstone/CollectingNeighborUpdater",
        "updateNeighborsAtExceptFromFacing",
        "HEAD",
        "Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/core/Direction;Lnet/minecraft/world/level/redstone/Orientation;",
        false,
    ),
    // The block a brush works on, which Pumpkin reads as the player uses it on the block.
    (
        "net/minecraft/world/item/BrushItem",
        "onUseTick",
        "REDIRECT net/minecraft/world/phys/BlockHitResult.getBlockPos()Lnet/minecraft/core/BlockPos; #0",
        "Lnet/minecraft/world/phys/BlockHitResult;Lnet/minecraft/world/level/Level;Lnet/minecraft/world/entity/LivingEntity;Lnet/minecraft/world/item/ItemStack;I)Lnet/minecraft/core/BlockPos;",
        false,
    ),
    // A chunk's structure data as it is read and saved, kept in the chunk's custom data.
    (
        "net/minecraft/world/level/chunk/storage/SerializableChunkData",
        "parse",
        "RETURN",
        "Lnet/minecraft/world/level/LevelHeightAccessor;Lnet/minecraft/world/level/chunk/PalettedContainerFactory;Lnet/minecraft/nbt/CompoundTag;",
        true,
    ),
    (
        "net/minecraft/server/level/ChunkMap",
        "save",
        "REDIRECT net/minecraft/world/level/chunk/storage/SerializableChunkData.copyOf(Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/world/level/chunk/ChunkAccess;)Lnet/minecraft/world/level/chunk/storage/SerializableChunkData;",
        "Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/world/level/chunk/ChunkAccess;)Lnet/minecraft/world/level/chunk/storage/SerializableChunkData;",
        false,
    ),
    // What a mod changes in world generation (see `pumpkin_world::generation::code_hooks`): the
    // noise settings' ore veins and the predicate of each heightmap type, read once the
    // initializers ran, and a level chunk as it is scheduled to unload, still loaded.
    (
        "net/minecraft/world/level/levelgen/NoiseGeneratorSettings",
        "oreVeinsEnabled",
        "HEAD",
        "",
        true,
    ),
    // A redirect whose handler returns the call's value: its parameters, then `)` and that.
    (
        "net/minecraft/world/level/levelgen/Heightmap",
        "<init>",
        "REDIRECT net/minecraft/world/level/levelgen/Heightmap$Types.isOpaque()Ljava/util/function/Predicate;",
        "Lnet/minecraft/world/level/levelgen/Heightmap$Types;)Ljava/util/function/Predicate;",
        false,
    ),
    (
        "net/minecraft/server/level/ChunkMap",
        "scheduleUnload",
        "HEAD",
        "JLnet/minecraft/server/level/ChunkHolder;",
        false,
    ),
    // Fabric API's biome modifications, as they start (`finalizeWorldGen`): the host runs the
    // handler before the code mods' modifiers, once the biomes are installed.
    (
        "net/fabricmc/fabric/impl/biome/modification/BiomeModificationImpl",
        "finalizeWorldGen",
        "HEAD",
        "Lnet/minecraft/core/RegistryAccess;",
        false,
    ),
    // The layout of an End city (`EndCityPieces.startHouseTower`), redirected by a mod whose
    // handler also takes the structure's `GenerationContext` (MixinExtras `@Local`).
    (
        "net/minecraft/world/level/levelgen/structure/structures/EndCityStructure",
        "generatePieces",
        "REDIRECT net/minecraft/world/level/levelgen/structure/structures/EndCityPieces.startHouseTower(Lnet/minecraft/world/level/levelgen/structure/templatesystem/StructureTemplateManager;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Rotation;Ljava/util/List;Lnet/minecraft/util/RandomSource;)V",
        "Lnet/minecraft/world/level/levelgen/structure/templatesystem/StructureTemplateManager;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Rotation;Ljava/util/List;Lnet/minecraft/util/RandomSource;Lnet/minecraft/world/level/levelgen/structure/Structure$GenerationContext;",
        false,
    ),
    // `DimensionType`'s vertical range, read for each vanilla dimension when the worlds load.
    (
        "net/minecraft/world/level/dimension/DimensionType",
        "minY",
        "HEAD",
        "",
        true,
    ),
    (
        "net/minecraft/world/level/dimension/DimensionType",
        "height",
        "HEAD",
        "",
        true,
    ),
    (
        WIRE,
        "updatePowerStrength",
        "HEAD",
        "Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/redstone/Orientation;Z",
        false,
    ),
    (
        WIRE,
        "onPlace",
        UPDATE_POWER,
        "Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/state/BlockState;Z",
        false,
    ),
    (
        WIRE,
        "affectNeighborsAfterRemoval",
        UPDATE_POWER,
        "Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/server/level/ServerLevel;Lnet/minecraft/core/BlockPos;Z",
        false,
    ),
    (
        WIRE,
        "neighborChanged",
        "HEAD",
        "Lnet/minecraft/world/level/block/state/BlockState;Lnet/minecraft/world/level/Level;Lnet/minecraft/core/BlockPos;Lnet/minecraft/world/level/block/Block;Lnet/minecraft/world/level/redstone/Orientation;Z",
        false,
    ),
    (
        LEVEL,
        "<init>",
        "TAIL",
        "Lnet/minecraft/server/MinecraftServer;Ljava/util/concurrent/Executor;Lnet/minecraft/world/level/storage/LevelStorageSource$LevelStorageAccess;Lnet/minecraft/world/level/storage/ServerLevelData;Lnet/minecraft/resources/ResourceKey;Lnet/minecraft/world/level/dimension/LevelStem;ZJLjava/util/List;Z",
        false,
    ),
    (
        "net/minecraft/server/MinecraftServer",
        "saveAllChunks",
        "HEAD",
        "ZZZ",
        true,
    ),
    (
        "net/minecraft/commands/Commands",
        "<init>",
        "INVOKE com/mojang/brigadier/CommandDispatcher.setConsumer(Lcom/mojang/brigadier/ResultConsumer;)V",
        "Lnet/minecraft/commands/Commands$CommandSelection;Lnet/minecraft/commands/CommandBuildContext;",
        false,
    ),
    (
        "net/minecraft/world/level/redstone/ExperimentalRedstoneUtils",
        "initialOrientation",
        "RETURN",
        "Lnet/minecraft/world/level/Level;Lnet/minecraft/core/Direction;Lnet/minecraft/core/Direction;",
        true,
    ),
    // The anvil's result once it is computed, which a mod may clear (XP Tome).
    (
        "net/minecraft/world/inventory/AnvilMenu",
        "createResult",
        "RETURN",
        "",
        false,
    ),
    // DataFixerUpper's componentization of pre-1.20.5 item stacks. Pumpkin does not upgrade
    // worlds from before 26.3, so vanilla never reaches this hook on it either.
    (
        "net/minecraft/util/datafix/fixes/ItemStackComponentizationFix",
        "fixItemStack",
        "TAIL",
        "Lnet/minecraft/util/datafix/fixes/ItemStackComponentizationFix$ItemStackData;Lcom/mojang/serialization/Dynamic;",
        false,
    ),
];

/// The injections Pumpkin's host has no hook for, as `mixin.handler en method point`.
pub fn unhooked(injections: &[ServerInjection]) -> Vec<String> {
    injections
        .iter()
        .filter(|injection| {
            !SERVER_HOOKS
                .iter()
                .any(|&(target, method, point, parameters, returnable)| {
                    // A redirect's handler takes the call's arguments, with no callback.
                    let callback = if point.starts_with("REDIRECT") || point.starts_with("WRAP") {
                        ""
                    } else if returnable {
                        RETURNABLE
                    } else {
                        CALLBACK
                    };
                    let descriptor = if parameters.contains(')') {
                        format!("({parameters}")
                    } else {
                        format!("({parameters}{callback})V")
                    };
                    injection.target == target
                        && injection.method == method
                        && injection.point == point
                        && injection.handler_descriptor == descriptor
                })
        })
        .map(|injection| {
            format!(
                "{}.{} en {}.{} {}",
                injection.mixin,
                injection.handler,
                injection.target.rsplit('/').next().unwrap_or_default(),
                injection.method,
                injection.point
            )
        })
        .collect()
}

/// The JSON files of a JAR, as `fabric.mod.json` and its mixin configurations, by path.
fn jar_resources(jar: &std::path::Path) -> Result<HashMap<String, String>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar)?)?;
    let mut found = HashMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index)?;
        let name = entry.name().to_owned();
        // Configurations are small; a large JSON file is data, not one of them.
        // NeoForge's metadata names its mixin configurations.
        let metadata = name == "META-INF/neoforge.mods.toml" || name == "META-INF/MANIFEST.MF";
        if !metadata && (!name.ends_with(".json") || name.starts_with("META-INF/"))
            || entry.size() > 1 << 20
        {
            continue;
        }
        let mut text = String::new();
        if std::io::Read::read_to_string(&mut entry, &mut text).is_ok() {
            found.insert(name, text);
        }
    }
    Ok(found)
}

/// Compiles the classes; with `exported`, only methods of those classes become entry points.
pub fn compile_classes(
    classes: &[Vec<u8>],
    exported: Option<&BTreeSet<String>>,
) -> Result<Compiled> {
    compile_woven(classes, exported, &[], &BTreeSet::new(), None)
}

/// `compile_classes` with the mixin classes the mods' configurations list woven in first.
fn compile_woven(
    classes: &[Vec<u8>],
    exported: Option<&BTreeSet<String>>,
    mixin_classes: &[String],
    entrypoints: &BTreeSet<String>,
    fml: Option<mixins::Fml>,
) -> Result<Compiled> {
    let neoforge = fml.is_some();
    let target = native::target()?;
    let mut module = native::new_module(target)?;
    let mut double = module.make_signature();
    double
        .params
        .extend([AbiParam::new(types::F64), AbiParam::new(types::F64)]);
    double.returns.push(AbiParam::new(types::F64));
    let fmod = module.declare_function("fmod", Linkage::Import, &double)?;
    let mut float = module.make_signature();
    float
        .params
        .extend([AbiParam::new(types::F32), AbiParam::new(types::F32)]);
    float.returns.push(AbiParam::new(types::F32));
    let fmodf = module.declare_function("fmodf", Linkage::Import, &float)?;
    let pointer = module.target_config().pointer_type();
    let mut allocate = module.make_signature();
    allocate
        .params
        .extend([AbiParam::new(pointer), AbiParam::new(pointer)]);
    allocate.returns.push(AbiParam::new(pointer));
    let calloc = module.declare_function("calloc", Linkage::Import, &allocate)?;
    let mut release = module.make_signature();
    release.params.push(AbiParam::new(pointer));
    let free = module.declare_function("free", Linkage::Import, &release)?;
    let mut emitter = Emitter {
        module: &mut module,
        pending: Vec::new(),
        fmod,
        fmodf,
        calloc,
        free,
        statics: HashMap::new(),
        early: BTreeSet::new(),
        refusal_sites: 0,
        typed_helper_count: 0,
        initializers: HashMap::new(),
        refusals: HashMap::new(),
        folded: HashMap::new(),
        strings: HashMap::new(),
        box_caches: HashMap::new(),
        box_ids: HashMap::new(),
        type_sets: HashMap::new(),
        dispatchers: HashMap::new(),
        collection_helpers: None,
        iterator_id: 0,
        other_list_ids: [0; 4],
        map_helpers: None,
        host: None,
        class_helpers: None,
        locales: None,
        typed_helpers: HashMap::new(),
        map_ids: maps::MapIds::default(),
        object_helpers: None,
        search: None,
        helpers: None,
        builder_helpers: None,
        string_id: 0,
        pattern_id: 0,
    };
    let mut rejected = BTreeMap::new();
    let mut exports = Vec::new();
    let mut parsed = Vec::new();
    // `java.lang.Enum` and `java.lang.Record` as the frontend models them, behind every enum
    // and record of the JAR.
    parsed.push(cafebabe::parse_class(ENUM_CLASS)?);
    parsed.push(cafebabe::parse_class(RECORD_CLASS)?);
    for bytes in classes {
        match cafebabe::parse_class(bytes) {
            Ok(class) => parsed.push(class),
            Err(_) => *rejected.entry("clase ilegible".to_owned()).or_default() += 1,
        }
    }
    if !mixin_classes.is_empty() {
        for bytes in MIXIN_CLASSES {
            parsed.push(cafebabe::parse_class(bytes)?);
        }
    }
    // A mod compiled against the server's classes gets the library models Minecraft's own
    // libraries would give it, unless the JAR brings the class itself.
    if exported.is_some_and(|own| !own.contains(MINECRAFT_MARKER)) {
        mixins::plain_collections(&mut parsed);
        mixins::minecraft_codecs(&mut parsed);
        for bytes in LIBRARY_MODELS {
            let class = cafebabe::parse_class(bytes)?;
            if !parsed
                .iter()
                .any(|other| other.this_class == class.this_class)
            {
                parsed.push(class);
            }
        }
        if mixins::stream_calls(&mut parsed) || uses_streams(&parsed) {
            for bytes in STREAM_MODELS {
                let class = cafebabe::parse_class(bytes)?;
                if !parsed.iter().any(|other| other.this_class == class.this_class) {
                    parsed.push(class);
                }
            }
        }
        if mixins::array_events(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/ArrayEvent")
        {
            parsed.push(cafebabe::parse_class(ARRAY_EVENT)?);
        }
        if mixins::parsed_boxes(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Parsed")
        {
            parsed.push(cafebabe::parse_class(PARSED)?);
        }
        if mixins::string_formats(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Formats")
        {
            parsed.push(cafebabe::parse_class(FORMATS)?);
        }
        for base in mixins::collection_bases(&mut parsed) {
            let bytes = match base {
                "pumpkin/library/LinkedListBase" => LINKED_LIST_BASE,
                "pumpkin/library/HashMapBase" => HASH_MAP_BASE,
                _ => LINKED_HASH_SET_BASE,
            };
            if !parsed.iter().any(|class| &*class.this_class == base) {
                parsed.push(cafebabe::parse_class(bytes)?);
            }
        }
        if mixins::saved_data(&mut parsed) {
            for bytes in SAVED_DATA_MODELS {
                let class = cafebabe::parse_class(bytes)?;
                if !parsed.iter().any(|other| other.this_class == class.this_class) {
                    parsed.push(class);
                }
            }
        }
        if mixins::char_calls(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Chars")
        {
            parsed.push(cafebabe::parse_class(CHARS)?);
        }
        if mixins::holder_streams(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Holders")
        {
            parsed.push(cafebabe::parse_class(HOLDERS)?);
        }
        if mixins::directory_streams(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/DirectoryListing")
        {
            parsed.push(cafebabe::parse_class(DIRECTORY_LISTING)?);
        }
        mixins::string_buffers(&mut parsed);
        mixins::awaited_threads(&mut parsed);
        if mixins::inert_executors(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/InertExecutor")
        {
            parsed.push(cafebabe::parse_class(INERT_EXECUTOR)?);
        }
        // `Class.forName`, which `inert_executors` points at the library's `Classes`.
        let bytes = mixins::byte_strings(&mut parsed);
        let looks_up = bytes || parsed.iter().any(|class| {
            class.methods.iter().any(|method| {
                crate::aot::bytecode::unique_code_body(method).is_ok_and(|body| {
                    body.bytecode.as_ref().is_some_and(|code| {
                        code.opcodes.iter().any(|(_, op)| matches!(op, Opcode::Invokestatic(call)
                            if call.class_name == "pumpkin/library/Classes" && call.name_and_type.name == "forName"))
                    })
                })
            })
        });
        if looks_up && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Classes") {
            parsed.push(cafebabe::parse_class(CLASSES)?);
        }
        if mixins::regex_calls(&mut parsed) {
            for bytes in REGEX_MODELS {
                let class = cafebabe::parse_class(bytes)?;
                if !parsed.iter().any(|other| other.this_class == class.this_class) {
                    parsed.push(class);
                }
            }
        }
        if mixins::config_enums(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/ConfigEnums")
        {
            parsed.push(cafebabe::parse_class(CONFIG_ENUMS)?);
        }
        // An `EnumMap`'s `forEach` and `putAll` are its tree's, which `map_put_all` rewrites.
        mixins::enum_maps(&mut parsed);
        mixins::map_put_all(&mut parsed);
        mixins::enum_sets(&mut parsed);
        mixins::collection_calls(&mut parsed);
        mixins::gson_bindings(&mut parsed);
        mixins::dusk_config_bindings(&mut parsed);
        if mixins::collective_globals(&mut parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/CollectiveGlobals")
        {
            parsed.push(cafebabe::parse_class(COLLECTIVE_GLOBALS)?);
        }
    } else {
        for bytes in MINECRAFT_MODELS {
            let class = cafebabe::parse_class(bytes)?;
            if !parsed
                .iter()
                .any(|other| other.this_class == class.this_class)
            {
                parsed.push(class);
            }
        }
    }
    mixins::immutable_factories(
        &mut parsed,
        exported.is_none_or(|own| own.contains(MINECRAFT_MARKER)),
    );
    // A target whose mixins could not be woven compiles none of its methods: as vanilla they
    // would not be what the mod makes them.
    let mut unwoven: BTreeSet<String> = BTreeSet::new();
    mixins::enum_value_of(&mut parsed);
    mixins::enum_reflection(&mut parsed);
    mixins::concurrent_maps(&mut parsed);
    mixins::enum_maps(&mut parsed);
    mixins::inherited_statics(&mut parsed);
    mixins::object_array_clones(&mut parsed);
    mixins::double_brace_collections(&mut parsed);
    mixins::kotlin_reflection(&mut parsed);
    mixins::map_copy_constructors(&mut parsed);
    mixins::entry_runners(&mut parsed, entrypoints);
    mixins::synthesize_sync_reloaders(&mut parsed);
    let subscribers: BTreeSet<Key> = if neoforge {
        let mods = mixins::neoforge_mods(&parsed, fml.unwrap_or(mixins::Fml::NeoForge))
            .into_iter()
            .map(|module| module.class)
            .collect();
        mixins::neoforge_runners(&mut parsed, &mods)?;
        let mut keys: BTreeSet<Key> = mixins::subscribers(&parsed)
            .into_iter()
            .map(|subscriber| (subscriber.class, subscriber.name, subscriber.descriptor))
            .collect();
        // What Bukkit calls on a plugin's objects: a command's executor and completer, and a
        // task's `run`.
        if fml == Some(mixins::Fml::Bukkit) {
            mixins::bukkit_plugin_lookups(&mut parsed);
            const CALLED: [(&str, &str); 3] = [
                ("onCommand", "(Lorg/bukkit/command/CommandSender;Lorg/bukkit/command/Command;Ljava/lang/String;[Ljava/lang/String;)Z"),
                ("onTabComplete", "(Lorg/bukkit/command/CommandSender;Lorg/bukkit/command/Command;Ljava/lang/String;[Ljava/lang/String;)Ljava/util/List;"),
                ("run", "()V"),
            ];
            for class in &parsed {
                for method in &class.methods {
                    let descriptor = method.descriptor.to_string();
                    if !method.access_flags.contains(MethodAccessFlags::STATIC)
                        && CALLED.iter().any(|(name, wanted)| method.name == *name && descriptor == *wanted)
                    {
                        keys.insert((class.this_class.to_string(), method.name.to_string(), descriptor));
                    }
                }
            }
        }
        keys
    } else {
        BTreeSet::new()
    };
    // What a script the server runs calls on the module's objects (GraalVM's host access).
    let subscribers: BTreeSet<Key> = subscribers
        .into_iter()
        .chain(mixins::script_exports(&parsed))
        .chain(mixins::reload_exports(&parsed))
        .collect();
    if exported.is_some_and(|own| !own.contains(MINECRAFT_MARKER)) {
        mixins::server_bridges(&mut parsed);
    }
    // Accessors of server classes become the classes' own members; the rest is woven.
    mixins::drop_unhooked(&mut parsed);
    let resolved = mixins::server_accessors(&mut parsed, mixin_classes);
    let mixin_classes: Vec<String> = mixin_classes.iter().filter(|name| !resolved.contains(*name)).cloned().collect();
    let mixin_classes = mixin_classes.as_slice();
    let woven = mixins::weave(&mut parsed, mixin_classes);
    let server_mixins: BTreeSet<String> = woven.server.keys().cloned().collect();
    for (target, reason) in woven.refused {
        *rejected.entry(format!("Mixin: {reason}")).or_default() += 1;
        unwoven.insert(target);
    }
    // What the mixins added is not part of their targets' API: it is no entry point.
    let added = woven.added;
    // Classes whose static methods another class may call: no `<clinit>` runs on the call.
    let callable: BTreeSet<String> = parsed
        .iter()
        .filter(|class| !class.methods.iter().any(|method| method.name == "<clinit>"))
        .map(|class| class.this_class.to_string())
        .collect();
    let _ = callable;
    // Host classes are the server's: none of their code compiles.
    let mut host_classes = host::host_classes(&parsed, &|name| {
        exported.is_none_or(|own| own.contains(name))
    });
    // A server mixin's target is the server's class, and so is the callback of its handlers
    // when no mixin joined a class of the JAR: the server makes it at its injection point.
    if !woven.server.is_empty() {
        host_classes.extend(woven.server.values().cloned());
        if !woven.any_woven {
            host_classes.extend([mixins::CALLBACK, mixins::RETURNABLE].map(str::to_owned));
        }
    }
    parsed.retain(|class| !host_classes.contains(&*class.this_class));
    if host::against_minecraft(&host_classes) {
        mixins::host_method_bridges(&mut parsed, &host_classes);
        mixins::optional_host_results(&mut parsed, &host_classes);
        // The bridges may call what a mod's classes call, as `Integer::valueOf`.
        if exported.is_some_and(|own| !own.contains(MINECRAFT_MARKER)) {
            if mixins::parsed_boxes(&mut parsed)
                && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Parsed")
            {
                parsed.push(cafebabe::parse_class(PARSED)?);
            }
            if mixins::char_calls(&mut parsed)
                && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Chars")
            {
                parsed.push(cafebabe::parse_class(CHARS)?);
            }
            if mixins::holder_streams(&mut parsed)
                && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Holders")
            {
                parsed.push(cafebabe::parse_class(HOLDERS)?);
            }
            mixins::collection_calls(&mut parsed);
        }
    }
    // After the bridges, which turn `CompoundTag.class::isInstance` into a call.
    if exported.is_some_and(|own| !own.contains(MINECRAFT_MARKER)) {
        if mixins::uses_class_casts(&parsed)
            && !parsed.iter().any(|class| &*class.this_class == "pumpkin/library/Classes")
        {
            parsed.push(cafebabe::parse_class(CLASSES)?);
        }
        mixins::class_casts(&mut parsed, &host_classes);
        mixins::random_overrides(&mut parsed);
    }
    // A mod's subclasses of the server's classes, as Fabric's and NeoForge's blocks and
    // entities, are server objects that keep their fields and run their constructors on it.
    let server_objects = neoforge || host::against_minecraft(&host_classes);
    if server_objects {
        mixins::hosted_constructors(&mut parsed, &host_classes, &server_mixins);
    }
    let mut plain = plain_classes(&parsed, &host_classes, &server_mixins, server_objects);
    plain.neoforge = neoforge;
    plain.installed = !entrypoints.is_empty();
    plain.subscribers = subscribers;
    emitter.string_id = plain.ids[strings::STRING];
    emitter.pattern_id = plain.ids[strings::PATTERN];
    emitter.iterator_id = plain.ids[collections::ITERATOR];
    emitter.other_list_ids = collections::OTHER_LISTS.map(|list| plain.ids[list]);
    let mut class_meta: HashMap<String, objects::ClassMeta> = HashMap::new();
    for class in &parsed {
        let simple = class
            .attributes
            .iter()
            .find_map(|attribute| match &attribute.data {
                cafebabe::attributes::AttributeData::InnerClasses(entries) => entries
                    .iter()
                    .find(|entry| *entry.inner_class_info == *class.this_class)
                    .map(|entry| entry.inner_name.as_deref().unwrap_or("").to_owned()),
                _ => None,
            });
        let enclosing = class.attributes.iter().any(|attribute| {
            matches!(
                attribute.data,
                cafebabe::attributes::AttributeData::EnclosingMethod { .. }
            )
        });
        class_meta.insert(
            class.this_class.to_string(),
            objects::ClassMeta {
                simple,
                superclass: class.super_class.as_ref().map(|name| name.to_string()),
                enclosing,
                is_interface: class
                    .access_flags
                    .contains(cafebabe::ClassAccessFlags::INTERFACE),
                is_enum: class
                    .access_flags
                    .contains(cafebabe::ClassAccessFlags::ENUM),
                is_synthetic: class
                    .access_flags
                    .contains(cafebabe::ClassAccessFlags::SYNTHETIC),
            },
        );
    }
    emitter.class_helpers = Some(emitter.class_helpers(&plain, &class_meta)?);
    let locales = emitter.module.declare_anonymous_data(false, false)?;
    let mut bytes = Vec::new();
    for index in 0..library::LOCALES.len() as i64 {
        bytes.extend(plain.ids[library::LOCALE].to_le_bytes());
        bytes.extend(index.to_le_bytes());
    }
    let mut description = cranelift_module::DataDescription::new();
    description.define(bytes.into_boxed_slice());
    emitter.module.define_data(locales, &description)?;
    emitter.locales = Some(locales);
    emitter.host = Some(emitter.host_data(
        plain.host_slots.len(),
        plain.ids[strings::STRING],
        plain.ids[host::FOREIGN],
    )?);
    emitter.map_ids = maps::MapIds {
        node: plain.ids[maps::NODE],
        list: plain.ids[collections::ARRAY_LIST],
        iterator: plain.ids[collections::ITERATOR],
        set_view: plain.ids[maps::SET_VIEW],
        values_view: plain.ids[maps::VALUES_VIEW],
        hash_set: plain.ids[maps::HASH_SET],
        linked_map: plain.ids[maps::LINKED_HASH_MAP],
        linked_set: plain.ids[maps::LINKED_HASH_SET],
    };
    emitter.collection_helpers = Some(emitter.collection_helpers()?);
    emitter.box_ids = boxes::BOXES
        .into_iter()
        .map(|kind| (kind, plain.ids[kind.class()]))
        .collect();
    emitter.helpers = Some(emitter.string_helpers(emitter.string_id)?);
    emitter.builder_helpers = Some(emitter.builder_helpers()?);
    let statics = static_fields(&parsed, &plain);
    let classes: BTreeMap<String, ClassInfo> = parsed
        .iter()
        .map(|class| {
            (
                class.this_class.to_string(),
                ClassInfo {
                    super_class: class.super_class.as_ref().map(ToString::to_string),
                    has_clinit: class.methods.iter().any(|method| method.name == "<clinit>"),
                    interfaces: class.interfaces.iter().map(ToString::to_string).collect(),
                    interface: class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE),
                    declares_defaults: class.access_flags.contains(cafebabe::ClassAccessFlags::INTERFACE)
                        && class.methods.iter().any(|method| {
                            !method.name.starts_with('<')
                                && !method.access_flags.intersects(
                                    MethodAccessFlags::STATIC | MethodAccessFlags::ABSTRACT,
                                )
                        }),
                },
            )
        })
        .collect();
    let found: Vec<_> = parsed
        .iter()
        .filter(|class| !unwoven.contains(&class.this_class.to_string()))
        .flat_map(|class| candidates(class, &plain, &mut rejected))
        .collect();
    let trace_all = std::env::var("PUMPKIN_AOT_TRACE").is_ok_and(|value| value == "all");
    if trace_all {
        for candidate in &found {
            eprintln!("CANDIDATE {}", key_text(&key(candidate)));
        }
    }
    let found = reachable(found, &plain, &classes, exported, &added);
    if trace_all {
        for candidate in &found {
            eprintln!("REACHED {}", key_text(&key(candidate)));
        }
    }
    let mut recursive = BTreeSet::new();
    let selected = select(
        found,
        &classes,
        &plain,
        &statics,
        &mut rejected,
        &mut recursive,
    );
    let compiled_keys: BTreeSet<Key> = selected
        .iter()
        .map(|(candidate, _)| key(candidate))
        .collect();
    let ready = initializable(&classes, &plain.host_classes, &|key| {
        compiled_keys.contains(key)
    });
    // shortcut: a store inside a loop of the `<clinit>` counts once, and an object of another
    // mutable class could still change after its store; check both if a field's first value
    // ever differs from its last.
    let mut writes: HashMap<(String, String), (usize, usize)> = HashMap::new();
    for class in &parsed {
        for method in &class.methods {
            let Some(code) = unique_code_body(method)
                .ok()
                .and_then(|body| body.bytecode.as_ref())
            else {
                continue;
            };
            for (_, opcode) in &code.opcodes {
                if let Opcode::Putstatic(member) = opcode
                    && let Some(field) = statics.resolve(member)
                {
                    let own = method.name == "<clinit>" && *class.this_class == *field.0;
                    // The rest of the `<clinit>` may fill an array or a collection it stored.
                    let filled = {
                        let descriptor = &*member.name_and_type.descriptor;
                        descriptor.starts_with('[')
                            || ["Ljava/util/", "Lit/unimi/", "Lcom/google/common/collect/"]
                                .iter()
                                .any(|prefix| descriptor.starts_with(prefix))
                    };
                    let count = writes.entry(field).or_default();
                    count.0 += 1 + usize::from(filled);
                    count.1 += usize::from(own);
                }
            }
        }
    }
    emitter.early = writes
        .into_iter()
        .filter(|(_, count)| *count == (1, 1))
        .map(|(field, _)| field)
        .collect();
    // Every field has its data: one of a class that cannot initialize is behind its refusal.
    for (index, field) in statics.fields.keys().enumerate() {
        let data = emitter.module.declare_data(
            &format!("pumpkin_aot_static_{index}"),
            Linkage::Local,
            true,
            false,
        )?;
        let mut description = cranelift_module::DataDescription::new();
        description.define_zeroinit(16);
        emitter.module.define_data(data, &description)?;
        emitter.statics.insert(field.clone(), data);
    }
    // An opaque static field's data is a flag: whether a store to it was refused.
    for (index, field) in statics.opaque.iter().enumerate() {
        let data = emitter.module.declare_data(
            &format!("pumpkin_aot_opaque_{index}"),
            Linkage::Local,
            true,
            false,
        )?;
        let mut description = cranelift_module::DataDescription::new();
        description.define_zeroinit(8);
        emitter.module.define_data(data, &description)?;
        emitter.statics.insert(field.clone(), data);
    }
    // A class needs an initializer when it or a superclass runs a `<clinit>`.
    // A class needs one also when an interface its initialization initializes runs one.
    let chain_initializes = |name: &str| {
        let mut current = Some(name.to_owned());
        while let Some(class) = current {
            let Some(info) = classes.get(&class) else {
                return false;
            };
            if info.has_clinit
                || default_superinterfaces(&class, &classes)
                    .iter()
                    .any(|interface| classes.get(interface).is_some_and(|info| info.has_clinit))
            {
                return true;
            }
            current = info.super_class.clone();
        }
        false
    };
    let permanent = emitter
        .module
        .declare_data(PERMANENT_ARENA, Linkage::Export, true, false)?;
    let mut description = cranelift_module::DataDescription::new();
    description.define_zeroinit(PERMANENT_HEADER);
    emitter.module.define_data(permanent, &description)?;
    let initializing = emitter
        .module
        .declare_data(INITIALIZING, Linkage::Export, true, false)?;
    let mut description = cranelift_module::DataDescription::new();
    description.define_zeroinit(16);
    emitter.module.define_data(initializing, &description)?;
    let site = emitter
        .module
        .declare_data(REFUSAL_SITE, Linkage::Export, true, false)?;
    let mut description = cranelift_module::DataDescription::new();
    description.define_zeroinit(8);
    emitter.module.define_data(site, &description)?;
    let failure = emitter
        .module
        .declare_data(INIT_FAILURE, Linkage::Export, true, false)?;
    let mut description = cranelift_module::DataDescription::new();
    description.define_zeroinit(8);
    emitter.module.define_data(failure, &description)?;
    let mut flags = BTreeMap::new();
    for class in ready.iter().filter(|class| chain_initializes(class)) {
        let mut signature = emitter.module.make_signature();
        signature.params.push(AbiParam::new(pointer));
        let id = emitter.module.declare_anonymous_function(&signature)?;
        emitter.initializers.insert(class.clone(), id);
        let flag = emitter.module.declare_data(
            &format!("pumpkin_aot_initialized_{}", flags.len()),
            Linkage::Local,
            true,
            false,
        )?;
        let mut description = cranelift_module::DataDescription::new();
        description.define_zeroinit(8);
        emitter.module.define_data(flag, &description)?;
        flags.insert(class.clone(), flag);
    }

    for class in classes
        .keys()
        .filter(|class| !ready.contains(*class) && chain_initializes(class))
    {
        if std::env::var_os("PUMPKIN_AOT_TRACE").is_some() {
            eprintln!("UNINITIALIZABLE {class}");
        }
        let id = emitter.refusal(class)?;
        emitter.refusals.insert(class.clone(), id);
    }
    emitter.folded = fold::fold(
        &parsed,
        emitter.initializers.keys().chain(emitter.refusals.keys()),
    );

    let mut ids = HashMap::new();
    // A recursive method's body, behind the depth-counting function its callers call.
    let mut bodies = HashMap::new();
    for (candidate, _) in &selected {
        let signature = java_signature(emitter.module, &candidate.parameters, candidate.result);
        let id = emitter.module.declare_anonymous_function(&signature)?;
        ids.insert(
            key(candidate),
            (id, candidate.parameters.clone(), candidate.result),
        );
        if recursive.contains(&key(candidate)) {
            bodies.insert(
                key(candidate),
                emitter.module.declare_anonymous_function(&signature)?,
            );
        }
    }
    let depth = emitter
        .module
        .declare_data("pumpkin_aot_depth", Linkage::Export, true, false)?;
    let mut description = cranelift_module::DataDescription::new();
    description.define_zeroinit(8);
    emitter.module.define_data(depth, &description)?;
    let compiled: BTreeSet<Key> = ids.keys().cloned().collect();
    for (method, (parameters, result)) in lambda_signatures(&plain, &|key| compiled.contains(key)) {
        let signature = java_signature(emitter.module, &parameters, result);
        let id = emitter.module.declare_anonymous_function(&signature)?;
        ids.insert(method, (id, parameters, result));
    }
    // What a profile's symbols (`.Lfn<hex id>`) are.
    if profiled() {
        for ((class, name, descriptor), (id, ..)) in &ids {
            eprintln!("FN {:x} {class}.{name}{descriptor}", id.as_u32());
        }
        for ((class, name, descriptor), id) in &bodies {
            eprintln!("FN {:x} {class}.{name}{descriptor}", id.as_u32());
        }
    }
    // `equals` and `hashCode` through `Object` call the compiled overrides.
    let object_helpers = emitter.object_helpers(&plain, &ids)?;
    emitter.search = Some(emitter.search_helper(object_helpers.equals)?);
    // The functions `compute*` and `merge` call: `Function.apply` and `BiFunction.apply` on
    // any class that implements them, lambdas included.
    let functions = [
        emitter.interface_helper(&plain, &ids, FUNCTION_APPLY, 1)?,
        emitter.interface_helper(&plain, &ids, BI_FUNCTION_APPLY, 2)?,
    ];
    // What a `TreeMap` compares with: `Comparator.compare` and `Comparable.compareTo`.
    let comparisons = [
        emitter.interface_helper(&plain, &ids, COMPARATOR_COMPARE, 2)?,
        emitter.interface_helper(&plain, &ids, COMPARABLE_COMPARE_TO, 1)?,
    ];
    emitter.map_helpers = Some(emitter.map_helpers(
        object_helpers.equals,
        object_helpers.hash,
        functions,
        comparisons,
        emitter.map_ids,
    )?);
    emitter.object_helpers = Some(object_helpers);
    emitter.define_string_helper(&plain, &ids)?;
    for lambda in plain.lambdas.values() {
        if let Some(&(id, ..)) = ids.get(&lambda.method) {
            emitter.lambda(lambda, id, &ids, &plain)?;
        }
    }
    for (candidate, stacks) in &selected {
        let (id, ..) = ids[&key(candidate)];
        if let Some(&body) = bodies.get(&key(candidate)) {
            emitter.method(candidate, stacks, &ids, &plain, &statics, body)?;
            emitter.depth_guard(id, body, &candidate.parameters, candidate.result, depth)?;
        } else {
            emitter.method(candidate, stacks, &ids, &plain, &statics, id)?;
        }
        if exported.is_some_and(|own| !own.contains(&candidate.class) && candidate.class != "pumpkin/library/HostStreams")
            || !entry_point(candidate, &plain, &added)
        {
            continue;
        }
        let symbol = format!("pumpkin_aot_general_{}", exports.len());
        let initializer = emitter.initializers.get(&candidate.class).copied();
        for shared in [false, true] {
            let name = if shared {
                format!("{symbol}_in")
            } else {
                symbol.clone()
            };
            emitter.export(
                &name,
                id,
                initializer,
                &candidate.parameters,
                candidate.result,
                shared,
            )?;
        }
        exports.push(Export {
            symbol,
            class: candidate.class.clone(),
            name: candidate.method.name.to_string(),
            descriptor: candidate.method.descriptor.to_string(),
            parameters: candidate.parameters.clone(),
            result: candidate.result,
        });
    }
    for (class, &flag) in &flags {
        let id = emitter.initializers[class];
        let parents: Vec<FuncId> = classes[class]
            .super_class
            .iter()
            .cloned()
            .chain(default_superinterfaces(class, &classes))
            .filter_map(|parent| emitter.initializers.get(&parent).copied())
            .collect();
        let clinit = ids
            .get(&(class.clone(), "<clinit>".to_owned(), "()V".to_owned()))
            .map(|(id, ..)| *id);
        emitter.initializer(class, id, flag, &parents, clinit, (permanent, initializing))?;
    }
    emitter.flush()?;
    Ok(Compiled {
        sizes: plain
            .classes
            .iter()
            .filter_map(|(name, layout)| {
                let modelled = std::iter::successors(Some(name), |class| plain.supers.get(*class))
                    .any(|class| collections::modelled(class) || class == strings::STRING_BUILDER);
                let shape = match modelled {
                    _ if name == maps::NODE => Shape::Node,
                    true => Shape::Collection,
                    false => Shape::Plain,
                };
                Some((*plain.ids.get(name)?, (layout.size, shape)))
            })
            .collect(),
        layouts: plain
            .classes
            .iter()
            .filter(|(name, _)| name.starts_with("net/minecraft/") || matches!(name.as_str(), "java/lang/Enum" | "java/util/UUID"))
            .filter_map(|(name, layout)| {
                let fields = layout.fields.iter().map(|(field, &(_, _, offset))| (field.clone(), offset)).collect();
                Some((name.clone(), (*plain.ids.get(name)?, layout.size, fields)))
            })
            .collect(),
        hosted_interfaces: plain
            .hosted_implements
            .iter()
            .map(|(class, interfaces)| {
                let parent = plain.hosted_supers.get(class).cloned().unwrap_or_default();
                (class.clone(), (parent, interfaces.clone()))
            })
            .collect(),
        object: module.finish().emit()?,
        exports,
        rejected,
        classes: plain
            .ids
            .iter()
            .map(|(name, &id)| (id, name.clone()))
            .collect(),
        host_slots: plain
            .host_slots
            .iter()
            .map(|(key, &slot)| (slot, key.clone()))
            .collect(),
        lambdas: plain
            .lambdas
            .values()
            // A body that takes the receiver gets it as its first captured word, or as the
            // first argument of a reference to a method of the receiver's type.
            .filter(|lambda| lambda.construct.is_none())
            .filter(|lambda| lambda.unbox.iter().all(Option::is_none) && lambda.rebox.is_none())
            .map(|lambda| {
                (
                    plain.ids[&lambda.class],
                    lambda.target.clone(),
                    lambda.captured.len(),
                )
            })
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::compile_jar;

    fn link(object: &[u8], directory: &std::path::Path) -> libloading::Library {
        let object_path = directory.join("module.o");
        let library = directory.join("module.so");
        std::fs::write(&object_path, object).unwrap();
        super::link_module(&object_path, &library).unwrap();
        // SAFETY: the module was just linked from this compiler's output.
        unsafe { libloading::Library::new(&library) }.unwrap()
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_MIXINS_JAR to tests/fixtures/general-aot-mixins built with javac"]
    fn weaves_mixins_like_mixin() {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        let jar = std::env::var("PUMPKIN_AOT_MIXINS_JAR").expect("PUMPKIN_AOT_MIXINS_JAR");
        let compiled = compile_jar(std::path::Path::new(&jar)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let module = link(&compiled.object, directory.path());
        let call = |name: &str, args: &[i64]| {
            let export = compiled
                .exports
                .iter()
                .find(|export| export.name == name)
                .unwrap_or_else(|| panic!("{name} not compiled: {:?}", compiled.rejected));
            // SAFETY: every export takes this ABI.
            let entry: libloading::Symbol<'_, Entry> =
                unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
            let mut out = 0;
            // SAFETY: one slot per parameter.
            let status = unsafe { entry(args.as_ptr(), &raw mut out) };
            (status, out)
        };
        // `@Inject` at HEAD, cancellable: a negative step returns -1 without running.
        assert_eq!(call("bumped", &[5, 3]), (0, 8));
        assert_eq!(call("bumped", &[5, -2]), (0, -1));
        // At RETURN, the callback sees and replaces the value.
        assert_eq!(call("doubled", &[4]), (0, 9));
        // At TAIL of a `void` method, with `@Shadow` and `@Unique` members.
        // `count()` gains the static field the mixin's initializer set.
        assert_eq!(call("resets", &[3]), (0, 3 + 7));
        assert_eq!(call("resets", &[0]), (0, 5 + 7));
        // `@Accessor` and `@Invoker` through the interface the target now implements.
        assert_eq!(call("accessed", &[2]), (0, 21));
        // `@ModifyConstant` is not woven yet: its target reports instead of running as vanilla.
        assert_eq!(call("guarded", &[-4]).0, 11, "UNSUPPORTED");
        // `@Redirect`, `@ModifyArg`, `@ModifyReturnValue`, `@ModifyExpressionValue` and
        // `@Inject` before a call.
        assert_eq!(call("shop", &[0, 7]), (0, 700));
        assert_eq!(call("shop", &[1, 7]), (0, 1003));
        assert_eq!(call("shop", &[2, 57]), (0, 10));
        assert_eq!(call("shop", &[3, 7]), (0, 5));
        assert_eq!(call("shop", &[4, 4]), (0, 12));
        assert_eq!(call("shop", &[4, 9]), (0, -5));
        // `@WrapOperation`: the handler runs the original call through `Operation.call`.
        assert_eq!(call("shop", &[5, 7]), (0, 1015));
        assert_eq!(call("shop", &[6, 2]), (0, (2 + 7) * 3 * 10));
        // `@WrapWithCondition` skips odd records; `@ModifyVariable` clamps the second argument.
        assert_eq!(call("shop", &[7, 3]), (0, 4 * 1000 + 300 + 9));
        assert_eq!(call("shop", &[7, 2]), (0, 2 * 1000 + 200 + 6));
        // `@WrapMethod`, static and on an instance.
        assert_eq!(call("shop", &[8, 3]), (0, 74));
        assert_eq!(call("shop", &[9, 4]), (0, 13));
        // Lambdas in the target and in its mixin: each `invokedynamic` keeps its own.
        assert_eq!(call("shop", &[10, 4]), (0, 15));
        assert_eq!(call("shop", &[10, -4]), (0, -5));
    }

    #[test]
    fn finds_the_methods_on_call_cycles() {
        let key = |name: &str| ("C".to_owned(), name.to_owned(), "()V".to_owned());
        use super::Key;
        use std::collections::{BTreeMap, BTreeSet};
        let graph: BTreeMap<Key, BTreeSet<Key>> = [
            ("a", vec!["b"]),
            ("b", vec!["a", "e"]),
            ("c", vec!["c"]),
            ("d", vec!["a"]),
            ("e", vec!["f"]),
        ]
        .into_iter()
        .map(|(from, to)| (key(from), to.into_iter().map(key).collect()))
        .collect();
        let expected: BTreeSet<Key> = ["a", "b", "c"].into_iter().map(key).collect();
        assert_eq!(super::on_cycles(&graph), expected);
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_OBJECTS_JAR to tests/fixtures/general-aot-objects compiled with javac"]
    fn runs_plain_objects_in_the_call_arena_like_java() {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        let jar = std::env::var("PUMPKIN_AOT_OBJECTS_JAR").expect("PUMPKIN_AOT_OBJECTS_JAR");
        let compiled = compile_jar(std::path::Path::new(&jar)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let module = link(&compiled.object, directory.path());
        let call = |name: &str, args: &[i64]| {
            let export = compiled
                .exports
                .iter()
                .find(|export| export.name == name)
                .unwrap_or_else(|| panic!("{name} not compiled"));
            // SAFETY: every export takes this ABI.
            let entry: libloading::Symbol<'_, Entry> =
                unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
            let mut out = 0;
            // SAFETY: one slot per parameter.
            let status = unsafe { entry(args.as_ptr(), &raw mut out) };
            (status, out)
        };
        assert_eq!(call("dot", &[1, 2, 3, 4]), (0, 11));
        // The write barrier: a static keeps the initializer's objects, never a call's.
        assert_eq!(call("kept", &[1]), (0, 6));
        // A static field may not keep one of the call's objects.
        assert_eq!(call("stored", &[1]).0, 11, "UNSUPPORTED");
        assert_eq!(call("holder", &[1]).0, 11, "UNSUPPORTED");
        // Permanent collections: read from any call, changed only by the initializer.
        assert_eq!(call("tableSum", &[2]), (0, 6 + 10 + 2));
        assert_eq!(call("staticGrown", &[1]).0, 11, "UNSUPPORTED");
        assert_eq!(call("capturedGrow", &[1]).0, 11, "UNSUPPORTED");
        // Enums over the frontend's `java.lang.Enum`: `values()` copies, `ordinal()` switches.
        assert_eq!(call("switched", &[1]), (0, 11));
        assert_eq!(call("valuesCopy", &[0]), (0, 13));
        // `Type::new` makes the object; `Type::method` on null is a NullPointerException.
        assert_eq!(call("constructed", &[2]), (0, 704));
        assert_eq!(call("constructed", &[1]).0, 2, "NullPointerException");
        // A reference that would need dispatch is not made: its `invokedynamic` reports.
        assert_eq!(call("overridden", &[0]).0, 11, "UNSUPPORTED");
        assert_eq!(call("npe", &[4]), (0, 5));
        assert_eq!(call("npe", &[3]).0, 2, "NullPointerException");
        assert_eq!(call("same", &[2]), (0, 1));
        assert_eq!(call("same", &[3]), (0, 0));
        assert_eq!(call("index", &[4]), (0, 5));
        assert_eq!(call("index", &[5]).0, 5, "ArrayIndexOutOfBoundsException");
        assert_eq!(call("sized", &[-3]).0, 4, "NegativeArraySizeException");
        assert_eq!(call("grid", &[10]), (0, 2 * 10 + 2 - 10 + 3));
        // Base squares, Table's origin and both initializers, which ran once, superclass first.
        assert_eq!(call("square", &[18]), (0, 4 + 25 + 11));
        assert_eq!(call("broken", &[1]).0, 6, "ExceptionInInitializerError");
        assert_eq!(call("broken", &[1]).0, 6, "NoClassDefFoundError");
        // Square overrides through super calls; Tri is not a Rect.
        assert_eq!(call("shapes", &[1]), (0, 1000 + 4 + 7));
        assert_eq!(call("kinds", &[1]), (0, 1 + 2 + 8));
        assert_eq!(call("kinds", &[2]), (0, 4 + 8));
        assert_eq!(call("width", &[2]).0, 7, "ClassCastException");
        // A capturing lambda behind the JAR's interface, one capturing `this`, and a JDK
        // `Consumer` that calls another lambda.
        assert_eq!(call("ops", &[6, 5, 2]), (0, 3));
        assert_eq!(call("ops", &[4, 5, 2]), (0, 1007));
        assert_eq!(call("counted", &[3]), (0, 9));
        assert_eq!(call("fill", &[1]), (0, 140));
        // Strings: interned literals, `hashCode`, a `switch` on a concatenation and `charAt`.
        assert_eq!(call("literal", &[1]), (0, 4359));
        assert_eq!(call("interned", &[1]), (0, 1));
        assert_eq!(call("command", &[2]), (0, 12));
        assert_eq!(call("command", &[3]), (0, 13));
        assert_eq!(call("copies", &[-7]), (0, 1));
        assert_eq!(call("at", &[0, 0]), (0, i64::from(b'a')));
        assert_eq!(call("at", &[0, 9]).0, 8, "StringIndexOutOfBoundsException");
        assert_eq!(call("at", &[3, 0]).0, 2, "NullPointerException");
        // `java.lang` calls: `Math.round` rounds half up and `clamp` rejects an empty range.
        assert_eq!(call("roundD", &[2.5_f64.to_bits() as i64]), (0, 3));
        assert_eq!(call("roundD", &[(-2.5_f64).to_bits() as i64]), (0, -2));
        assert_eq!(call("clamp", &[5, 10, 1]).0, 9, "IllegalArgumentException");
        // Default methods, `Interface.super.m()` and `StringBuilder`.
        assert_eq!(call("defaults", &[2, 3]), (0, 6));
        assert_eq!(call("defaults", &[3, 3]), (0, 18));
        assert_eq!(call("seeded", &[0, 4]), (0, i64::from(b'0') + 6));
        assert_eq!(
            call("seeded", &[0, 6]).0,
            8,
            "StringIndexOutOfBoundsException"
        );
        assert_eq!(call("seeded", &[3, 0]).0, 2, "NullPointerException");
        assert_eq!(call("capacity", &[-3]).0, 4, "NegativeArraySizeException");
        // Exceptions: thrown objects escape with their class, handlers catch them from callees,
        // `finally` runs, and what the JVM raises is caught by class.
        assert_eq!(call("escapes", &[-1]).0, 10, "IllegalArgumentException");
        assert_eq!(call("caught", &[2000]), (0, -2000));
        assert_eq!(call("caught", &[15]), (0, 7 * 100 + 15));
        assert_eq!(call("raised", &[1, 0]), (0, -1));
        assert_eq!(call("raised", &[1, 1]), (0, -3));
        assert_eq!(call("cleaned", &[-5]), (0, -10 + 7));
        assert_eq!(call("rethrown", &[0]).0, 10, "IllegalStateException");
        // `valueOf` returns the JDK's cached boxes exactly from -128 to 127.
        for (value, cached) in [(127, 1), (128, 0), (-128, 1), (-129, 0)] {
            assert_eq!(call("identity", &[value]).1 & 1, cached, "{value}");
        }
        assert_eq!(call("unboxed", &[1]).0, 2, "NullPointerException");
        assert_eq!(call("flags", &[1]), (0, 1));
        // `ArrayList` through `List`, with the JDK's exceptions.
        assert_eq!(call("grown", &[2]), (0, 2 * 1000 + 2));
        assert_eq!(call("indexed", &[3, 1]), (0, 1100 - 1 + 70 + 2));
        assert_eq!(call("indexed", &[3, 3]).0, 12, "IndexOutOfBoundsException");
        assert_eq!(
            call("modified", &[5]).0,
            14,
            "ConcurrentModificationException"
        );
        assert_eq!(call("drained", &[2]).0, 13, "NoSuchElementException");
        // `equals` through `Object`: an inherited override, identity without one.
        assert_eq!(call("objects", &[2, 3]), (0, 1 | 2 | 8 | 16));
        // `toString` of an inherited override and `String.valueOf(null)`, as the JVM printed;
        // `Object.toString` holds an identity hash, as arbitrary as the JVM's.
        assert_eq!(call("explicit", &[7]), (0, 0x1f8a_04f5));
        assert_eq!(call("objectText", &[7]).0, 0, "Object.toString");
        // A `synchronized` override runs: only a `null` monitor is observable.
        assert_eq!(call("locked", &[4]), (0, 1));
        // `HashMap` iterates in the JDK's order, values printed by the JVM: nine and ten
        // colliding keys resize the table instead of making a tree; fifteen would need one.
        assert_eq!(call("collided", &[9]), (0, 0x2ab_feb2_d399));
        assert_eq!(call("collided", &[10]), (0, 0x52d3_d7a7_a1fe));
        assert_eq!(call("collided", &[15]).0, 11, "tree bin");
        assert_eq!(
            call("mapModified", &[10]).0,
            14,
            "ConcurrentModificationException"
        );
        assert_eq!(call("mapCapacity", &[-1]).0, 9, "IllegalArgumentException");
        // `HashSet` on the map's table, and a key view that removes a null value's key.
        assert_eq!(call("keys", &[0]), (0, 1 + 5 * 10 + 100));
        assert_eq!(
            call("addToView", &[1]).0,
            15,
            "UnsupportedOperationException"
        );
        // `Iterator.remove`: once per `next`, and checked against the collection.
        assert_eq!(call("misused", &[1]), (0, 10 + 2));
        assert_eq!(call("misused", &[0]).0, 16, "IllegalStateException");
        assert_eq!(
            call("changed", &[1]).0,
            14,
            "ConcurrentModificationException"
        );
        // `"d=" + 0.0 + " f=" + -0.0f + ...`, hashed as the JVM printed it.
        assert_eq!(
            call("joined", &[0, 0x8000_0000]),
            (0, i64::from(0xfee0_9853_u32 as i32))
        );
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_LIBRARY_JARS to app.jar:lib.jar of tests/fixtures/general-aot-library"]
    fn resolves_a_library_jar_and_exports_only_the_application() {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        let jars = std::env::var("PUMPKIN_AOT_LIBRARY_JARS").expect("PUMPKIN_AOT_LIBRARY_JARS");
        let (app, lib) = jars.split_once(':').expect("app.jar:lib.jar");
        let compiled =
            super::compile_jars(std::path::Path::new(app), &[std::path::Path::new(lib)]).unwrap();
        assert!(
            compiled
                .exports
                .iter()
                .all(|export| export.class == "app/Axes")
        );
        let directory = tempfile::tempdir().unwrap();
        let module = link(&compiled.object, directory.path());
        let call = |name: &str, args: &[i64]| {
            let export = compiled
                .exports
                .iter()
                .find(|export| export.name == name)
                .unwrap_or_else(|| panic!("{name} not compiled"));
            // SAFETY: every export takes this ABI.
            let entry: libloading::Symbol<'_, Entry> =
                unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
            let mut out = 0;
            // SAFETY: one slot per parameter.
            let status = unsafe { entry(args.as_ptr(), &raw mut out) };
            (status, out)
        };
        let float = |value: f32| i64::from(value.to_bits());
        // (1 + 1) * SCALE[3] + 2 - Y.y, with the library's class behind an interface field.
        assert_eq!(call("project", &[float(1.0), float(2.0)]), (0, float(4.0)));
        assert_eq!(call("axis", &[0]), (0, 1));
        assert_eq!(call("axis", &[1]), (0, 0));
    }

    #[test]
    #[ignore = "set PUMPKIN_AOT_MC_JAR to the Minecraft 26.3 server jar"]
    fn compiles_and_runs_minecraft_math_like_java() {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        let jar = std::env::var("PUMPKIN_AOT_MC_JAR").expect("PUMPKIN_AOT_MC_JAR");
        let compiled = compile_jar(std::path::Path::new(&jar)).unwrap();
        assert!(compiled.exports.len() > 300, "{}", compiled.exports.len());
        let directory = tempfile::tempdir().unwrap();
        let object = directory.path().join("module.o");
        let library = directory.path().join("module.so");
        std::fs::write(&object, &compiled.object).unwrap();
        super::link_module(&object, &library).unwrap();
        // SAFETY: the module was just linked from this compiler's output.
        let module = unsafe { libloading::Library::new(&library) }.unwrap();
        let call = |name: &str, descriptor: &str, args: &[i64]| {
            let export = compiled
                .exports
                .iter()
                .find(|export| {
                    export.class == "net/minecraft/util/Mth"
                        && export.name == name
                        && export.descriptor == descriptor
                })
                .unwrap_or_else(|| panic!("Mth.{name}{descriptor} not compiled"));
            // SAFETY: every export takes this ABI.
            let entry: libloading::Symbol<'_, Entry> =
                unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
            let mut out = 0;
            // SAFETY: one slot per parameter.
            let status = unsafe { entry(args.as_ptr(), &raw mut out) };
            (status, out)
        };
        assert_eq!(call("clamp", "(III)I", &[5, 0, 3]), (0, 3));
        assert_eq!(call("floorDiv", "(II)I", &[-7, 2]), (0, -4));
        assert_eq!(
            call("floorDiv", "(II)I", &[7, 0]).0,
            1,
            "ArithmeticException"
        );
        assert_eq!(call("isPowerOfTwo", "(I)Z", &[64]), (0, 1));
        let (status, bits) = call(
            "lengthSquared",
            "(DD)D",
            &[3f64.to_bits() as i64, 4f64.to_bits() as i64],
        );
        assert_eq!((status, f64::from_bits(bits as u64)), (0, 25.0));
    }

    #[test]
    fn differential_charsequence_superinterface_and_reader() {
        use crate::aot::general_runtime::{
            GeneralModule, HostSlot, handle_of, in_one_arena, object_array, read_string, string,
            wrap,
        };
        use std::io::{Read, Write};
        use std::sync::{Arc, Mutex};
        use zip::write::SimpleFileOptions;

        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let cls_dir = dir.path().join("classes");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&cls_dir).unwrap();

        let utf8_file = dir.path().join("utf8.txt");
        std::fs::write(&utf8_file, "café ñ\n").unwrap();

        let zip_file = dir.path().join("sample.zip");
        {
            let file = std::fs::File::create(&zip_file).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            zw.start_file("inner.txt", SimpleFileOptions::default()).unwrap();
            zw.write_all(b"zipped-ok").unwrap();
            zw.finish().unwrap();
        }
        let copy_out = dir.path().join("res-copy.txt");
        let zip_out = dir.path().join("zip-copy.txt");

        let java_src = r##"
import java.io.BufferedReader;
import java.io.File;
import java.io.FileInputStream;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.nio.file.StandardCopyOption;
import java.text.DecimalFormat;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.WeakHashMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.TimeUnit;
import java.util.function.Predicate;
import java.util.zip.ZipEntry;
import java.util.zip.ZipInputStream;

public class DiffTest {
    interface Base {
        default String tag() { return "base-default"; }
    }
    interface Mid extends Base {}
    static class Impl implements Mid {
        String superTag() { return Mid.super.tag(); }
    }
    /** A map with none of `Map`'s default methods, as Kotlin's `EmptyMap`. */
    static class OneEntry implements Map<String, Integer> {
        private Integer held = 1;
        public int size() { return held == null ? 0 : 1; }
        public boolean isEmpty() { return held == null; }
        public boolean containsKey(Object k) { return "a".equals(k) && held != null; }
        public boolean containsValue(Object v) { return v.equals(held); }
        public Integer get(Object k) { return "a".equals(k) ? held : null; }
        public Integer put(String k, Integer v) { Integer old = held; held = v; return old; }
        public Integer remove(Object k) { Integer old = held; held = null; return old; }
        public void putAll(Map<? extends String, ? extends Integer> m) { throw new UnsupportedOperationException(); }
        public void clear() { held = null; }
        public java.util.Set<String> keySet() { return new java.util.HashSet<>(); }
        public java.util.Collection<Integer> values() { return new java.util.ArrayList<>(); }
        public java.util.Set<Map.Entry<String, Integer>> entrySet() { return new java.util.HashSet<>(); }
    }
    static class SubMap extends HashMap<String, Integer> {
        private final String tag;
        SubMap(String tag) { super(); this.tag = tag; }
        String tag() { return tag; }
        int superSize() { return super.size(); }
        @Override public Integer getOrDefault(Object k, Integer d) { return super.getOrDefault(k, d); }
        @Override public boolean remove(Object k, Object v) { return super.remove(k, v); }
    }

    static String inspectCharSeq(Object obj) {
        StringBuilder out = new StringBuilder();
        out.append(obj instanceof CharSequence).append('|');
        CharSequence cs = (CharSequence) obj;
        out.append(cs.length()).append('|');
        out.append(cs.isEmpty()).append('|');
        out.append(cs.charAt(1)).append('|');
        out.append(cs.subSequence(1, 4).toString());
        try {
            cs.subSequence(0, 99);
            out.append("|no-ex");
        } catch (StringIndexOutOfBoundsException e) {
            out.append("|siobe");
        }
        return out.toString();
    }

    static String readAll(File f) throws Exception {
        StringBuilder s = new StringBuilder();
        try (InputStreamReader r = new InputStreamReader(new FileInputStream(f))) {
            int ch;
            while ((ch = r.read()) != -1) {
                s.append((char) ch);
            }
        }
        return s.toString();
    }

    static String inspectClass(Class<?> c) {
        Class<?> ct = c.getComponentType();
        return c.getName()
            + "|" + c.getSimpleName()
            + "|" + c.getCanonicalName()
            + "|" + c.isAnonymousClass()
            + "|" + c.isLocalClass()
            + "|" + c.isArray()
            + "|" + (ct == null ? "null" : ct.getName())
            + "|" + c.isInterface()
            + "|" + c.isPrimitive();
    }

    public static String runAll(String utf8Path, String zipPath, String resOut, String zipOut) throws Exception {
        StringBuilder sb = new StringBuilder();
        sb.append(inspectCharSeq("hello")).append('\n');
        sb.append(inspectCharSeq(new StringBuilder("world"))).append('\n');
        CharSequence emp = "";
        CharSequence esb = new StringBuilder();
        sb.append(emp.isEmpty()).append('|').append(esb.isEmpty()).append('|').append(((CharSequence) "").length()).append('\n');
        sb.append(new Impl().superTag()).append('\n');
        sb.append(readAll(new File(utf8Path)));

        Path resTarget = Paths.get(resOut);
        try (InputStream in = DiffTest.class.getResourceAsStream("/res.txt")) {
            long n = Files.copy(in, resTarget, StandardCopyOption.REPLACE_EXISTING);
            sb.append("res=").append(n).append(':').append(readAll(resTarget.toFile())).append('\n');
        }

        Path zipTarget = Paths.get(zipOut);
        try (ZipInputStream zin = new ZipInputStream(new FileInputStream(new File(zipPath)))) {
            ZipEntry entry = zin.getNextEntry();
            long n = Files.copy(zin, zipTarget, StandardCopyOption.REPLACE_EXISTING);
            sb.append("zip=").append(entry.getName()).append('|').append(entry.isDirectory())
              .append('|').append(n).append(':').append(readAll(zipTarget.toFile())).append('\n');
        }
        try (BufferedReader br = new BufferedReader(new InputStreamReader(new FileInputStream(new File(utf8Path)), StandardCharsets.UTF_8), 1024);
             StringWriter sw = new StringWriter()) {
            char[] buf = new char[4];
            int r;
            while ((r = br.read(buf, 0, buf.length)) != -1) {
                sw.write(buf, 0, r);
            }
            sb.append("sw=").append(sw.toString());
        }
        sb.append("prim=").append(int.class.isPrimitive())
          .append('|').append(void.class.isPrimitive())
          .append('|').append(String.class.isPrimitive())
          .append('|').append(Void.class.isPrimitive()).append('\n');
        class Local {}
        Object anon = new Base() {};
        sb.append("cls0=").append(inspectClass(DiffTest.class)).append('\n');
        sb.append("cls1=").append(inspectClass(Impl.class)).append('\n');
        sb.append("cls2=").append(inspectClass(Base.class)).append('\n');
        sb.append("cls3=").append(inspectClass(anon.getClass())).append('\n');
        sb.append("cls4=").append(inspectClass(Local.class)).append('\n');
        sb.append("cls5=").append(inspectClass(int.class)).append('\n');

        ArrayList<String> al = new ArrayList<>();
        al.add("a"); al.add("b"); al.add("c"); al.add("d");
        List<String> imm = List.of("a", "b", "c", "d");
        sb.append("sub=").append(al.subList(1, 3).size()).append('|').append(al.subList(1, 3).get(1))
          .append('|').append(imm.subList(1, 3).get(0)).append('|').append(imm.subList(2, 2).size());
        try { al.subList(-1, 2); sb.append("|no-oob"); } catch (IndexOutOfBoundsException e) { sb.append("|oob"); }
        try { al.subList(3, 1); sb.append("|no-iae"); } catch (IllegalArgumentException e) { sb.append("|iae"); }
        List<String> cut = new ArrayList<>(imm);
        cut.subList(1, 3).clear();
        sb.append("|cut=").append(cut.size()).append(cut.get(0)).append(cut.get(1));
        cut.subList(1, cut.size()).clear();
        sb.append('|').append(cut.size()).append(cut.get(0));
        java.util.regex.Matcher argument = java.util.regex.Pattern.compile("^\\[([^]]+)][])]").matcher("[from]] item");
        sb.append("|rx=").append(argument.find()).append(argument.group(1)).append(argument.end());
        for (String name : new String[] {"", "tm_toast", "\u00f1 \u20ac \ud83d\ude00 un nombre que ocupa mas de un bloque de MD5"}) {
            byte[] bytes = name.getBytes(StandardCharsets.UTF_8);
            sb.append("|md5=").append(bytes.length).append(java.util.UUID.nameUUIDFromBytes(bytes));
        }
        sb.append('\n');

        sb.append("hash=").append(Integer.hashCode(42))
          .append('|').append(Boolean.hashCode(true))
          .append('|').append(Boolean.hashCode(false))
          .append('|').append(Long.hashCode(1234567890123L))
          .append('|').append(Double.hashCode(3.5))
          .append('|').append(Float.hashCode(2.5f)).append('\n');

        sb.append("lib=").append(Integer.compareUnsigned(-1, 1))
          .append('|').append(Long.compareUnsigned(-1L, 1L))
          .append('|').append(Math.toRadians(180.0))
          .append('|').append(Math.toDegrees(Math.PI)).append('\n');

        sb.append("sbobj=").append((Object) "abc").append((Object) null).append((Object) Integer.valueOf(7)).append('\n');
        try (FileInputStream fis = new FileInputStream(new File(utf8Path))) {
            sb.append("bytes=").append(fis.readAllBytes().length).append('\n');
        }
        SubMap sub = new SubMap("tag");
        sub.put("a", 1);
        sub.put("b", 2);
        WeakHashMap<String, String> weak = new WeakHashMap<>();
        weak.put("w", "v");
        Map<String, String> dbl = new HashMap<String, String>() {{ put("dk", "dv"); }};
        for (Map<String, Integer> own : List.of(new OneEntry(), sub)) {
            sb.append("own=").append(own.getOrDefault("a", 9)).append('|').append(own.getOrDefault("z", 9))
              .append('|').append(own.merge("a", 4, Integer::sum)).append('|').append(own.putIfAbsent("a", 7))
              .append('|').append(own.computeIfPresent("a", (k, v) -> v - 4)).append('|').append(own.get("a")).append('\n');
        }
        sb.append("submap=").append(sub.tag()).append('|').append(sub.superSize()).append('|')
          .append(sub.getOrDefault("a", 9)).append('|').append(sub.getOrDefault("z", 9)).append('|')
          .append(sub.remove("a", 99)).append('|').append(sub.remove("a", 1)).append('|')
          .append(sub.keySet().size()).append('|').append(sub.entrySet().size()).append('|')
          .append(sub.values().size()).append('|').append(weak.get("w")).append('|')
          .append(dbl.get("dk")).append('\n');

        Predicate<Integer> gt2 = x -> x > 2;
        Predicate<Integer> lt6 = x -> x < 6;
        Predicate<Integer> combined = gt2.and(lt6).or(x -> x == 10).negate();
        DecimalFormat df = new DecimalFormat("#.##");
        ExecutorService exec = Executors.newSingleThreadExecutor(r -> new Thread(r));
        exec.shutdown();
        boolean term = exec.awaitTermination(1, TimeUnit.SECONDS);
        ConcurrentHashMap<String, Integer> cmap = new ConcurrentHashMap<>();
        cmap.put("x", 3);
        cmap.put("y", 4);
        int[] sum = {0};
        cmap.forEachValue(1L, v -> sum[0] += v);
        sb.append("batch=").append(combined.test(4)).append('|').append(combined.test(10)).append('|').append(combined.test(1))
          .append('|').append(df.format(Float.valueOf(12.345f))).append('|').append(df.format(Float.valueOf(2.0f)))
          .append('|').append(term).append('|').append(sum[0]).append('\n');
        return sb.toString();
    }

    public static void main(String[] args) throws Exception {
        System.out.println(runAll(args[0], args[1], args[2], args[3]));
    }
}
"##;

        let java_path = src_dir.join("DiffTest.java");
        std::fs::write(&java_path, java_src).unwrap();

        let java_bin = std::env::var_os("PUMPKIN_JAVA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("java"));
        let javac_bin = java_bin.with_file_name("javac");

        let compile = std::process::Command::new(&javac_bin)
            .arg("-d")
            .arg(&cls_dir)
            .arg(&java_path)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "javac failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        std::fs::write(cls_dir.join("res.txt"), "resource-payload").unwrap();

        let jvm = std::process::Command::new(&java_bin)
            .arg("-Duser.language=en")
            .arg("-Duser.country=US")
            .arg("-cp")
            .arg(&cls_dir)
            .arg("DiffTest")
            .arg(&utf8_file)
            .arg(&zip_file)
            .arg(&copy_out)
            .arg(&zip_out)
            .output()
            .unwrap();
        assert!(
            jvm.status.success(),
            "java failed: {}",
            String::from_utf8_lossy(&jvm.stderr)
        );
        let jvm_out = String::from_utf8(jvm.stdout).unwrap();
        let _ = std::fs::remove_file(&copy_out);
        let _ = std::fs::remove_file(&zip_out);

        let jar_path = dir.path().join("diff.jar");
        {
            let file = std::fs::File::create(&jar_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            for entry in std::fs::read_dir(&cls_dir).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().to_string_lossy().into_owned();
                zip.start_file(name, SimpleFileOptions::default()).unwrap();
                zip.write_all(&std::fs::read(entry.path()).unwrap()).unwrap();
            }
            zip.finish().unwrap();
        }

        let cache = dir.path().join("cache");
        let (mod_dir, _) = crate::aot::general_cached(&jar_path, &cache, &[]).unwrap();

        let paths: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(vec![None]));
        let streams: Arc<Mutex<Vec<Option<Vec<u8>>>>> = Arc::new(Mutex::new(Vec::new()));
        let offsets: Arc<Mutex<Vec<usize>>> = Arc::new(Mutex::new(Vec::new()));
        let zips: Arc<Mutex<Vec<Option<(Vec<u8>, usize, Option<(String, bool, Vec<u8>)>)>>>> =
            Arc::new(Mutex::new(Vec::new()));
        let printed = Arc::new(Mutex::new(String::new()));
        let jar_for_res = jar_path.clone();

        let paths_c = paths.clone();
        let streams_c = streams.clone();
        let offsets_c = offsets.clone();
        let zips_c = zips.clone();
        let printed_c = printed.clone();

        let module = GeneralModule::load(
            &mod_dir,
            Box::new(move |slot: &HostSlot, receiver: Option<u64>, args: &[i64]| {
                let class = slot.class.rsplit('/').next().unwrap_or(&slot.class);
                match (class, slot.name.as_str()) {
                    ("System", "static.out") => Some(wrap(u64::MAX - 2)),
                    ("PrintStream", "println") => {
                        let line = read_string(args[0])?;
                        let mut out = printed_c.lock().unwrap();
                        out.push_str(&line);
                        out.push('\n');
                        Some(0)
                    }
                    ("File", "<init>") => {
                        let p = read_string(args[0])?;
                        let mut guard = paths_c.lock().unwrap();
                        let id = guard.len() as u64;
                        guard.push(Some(p));
                        Some(wrap(id))
                    }
                    ("File", "toPath") => Some(wrap(receiver?)),
                    ("Paths", "get") => {
                        let p = read_string(args[0])?;
                        let mut guard = paths_c.lock().unwrap();
                        let id = guard.len() as u64;
                        guard.push(Some(p));
                        Some(wrap(id))
                    }
                    ("Path", "toFile") => Some(wrap(receiver?)),
                    ("StandardCopyOption", "static.REPLACE_EXISTING") => Some(wrap(u64::MAX - 1)),
                    ("StandardCopyOption" | "CopyOption", "instanceof") => {
                        Some(i64::from(receiver == Some(u64::MAX - 1)))
                    }
                    ("StandardCharsets", "static.UTF_8") => Some(wrap(u64::MAX - 3)),
                    ("Charset", "name") if receiver == Some(u64::MAX - 3) => Some(string("UTF-8")),
                    ("HostFiles", "openFile") => {
                        let h = handle_of(args[0])? as usize;
                        let p = paths_c.lock().unwrap().get(h)?.clone()?;
                        let bytes = std::fs::read(p).ok()?;
                        let mut sg = streams_c.lock().unwrap();
                        let mut og = offsets_c.lock().unwrap();
                        let id = sg.len() as i64;
                        sg.push(Some(bytes));
                        og.push(0);
                        Some(id)
                    }
                    ("HostFiles", "openResource") => {
                        let res_path = read_string(args[1])?;
                        let name = res_path.trim_start_matches('/');
                        let file = std::fs::File::open(&jar_for_res).ok()?;
                        let mut archive = zip::ZipArchive::new(file).ok()?;
                        let mut entry = archive.by_name(name).ok()?;
                        let mut bytes = Vec::new();
                        entry.read_to_end(&mut bytes).ok()?;
                        let mut sg = streams_c.lock().unwrap();
                        let mut og = offsets_c.lock().unwrap();
                        let id = sg.len() as i64;
                        sg.push(Some(bytes));
                        og.push(0);
                        Some(id)
                    }
                    ("HostFiles", "readChunk") => {
                        let id = args[0] as usize;
                        let max = (args[1] as usize).min(65_536);
                        let sg = streams_c.lock().unwrap();
                        let mut og = offsets_c.lock().unwrap();
                        let bytes = sg.get(id)?.as_ref()?;
                        let start = *og.get(id)?;
                        let end = (start + max).min(bytes.len());
                        *og.get_mut(id)? = end;
                        let latin1: String =
                            bytes[start..end].iter().map(|&b| char::from(b)).collect();
                        Some(string(&latin1))
                    }
                    ("HostFiles", "copyStream") => {
                        let sid = args[0] as usize;
                        let th = handle_of(args[1])? as usize;
                        let target = paths_c.lock().unwrap().get(th)?.clone()?;
                        let sg = streams_c.lock().unwrap();
                        let mut og = offsets_c.lock().unwrap();
                        let bytes = sg.get(sid)?.as_ref()?;
                        let start = *og.get(sid)?;
                        let slice = &bytes[start..];
                        std::fs::write(target, slice).ok()?;
                        *og.get_mut(sid)? = bytes.len();
                        Some(slice.len() as i64)
                    }
                    ("HostFiles", "closeStream") => {
                        let id = args[0] as usize;
                        if let Some(s) = streams_c.lock().unwrap().get_mut(id) {
                            *s = None;
                        }
                        Some(0)
                    }
                    ("HostFiles", "openZip") => {
                        let sid = args[0] as usize;
                        let bytes = streams_c.lock().unwrap().get_mut(sid)?.take()?;
                        let mut zg = zips_c.lock().unwrap();
                        let id = zg.len() as i64;
                        zg.push(Some((bytes, 0, None)));
                        Some(id)
                    }
                    ("HostFiles", "nextZipEntry") => {
                        let zid = args[0] as usize;
                        let mut zg = zips_c.lock().unwrap();
                        let (bytes, next_idx, cur) = zg.get_mut(zid)?.as_mut()?;
                        *cur = None;
                        let mut archive =
                            zip::ZipArchive::new(std::io::Cursor::new(bytes.as_slice())).ok()?;
                        if *next_idx >= archive.len() {
                            return Some(0);
                        }
                        let mut entry = archive.by_index(*next_idx).ok()?;
                        *next_idx += 1;
                        let name = entry.name().to_owned();
                        let is_dir = entry.is_dir();
                        let mut body = Vec::new();
                        entry.read_to_end(&mut body).ok()?;
                        *cur = Some((name.clone(), is_dir, body));
                        Some(string(&name))
                    }
                    ("HostFiles", "zipEntryIsDirectory") => {
                        let zid = args[0] as usize;
                        let zg = zips_c.lock().unwrap();
                        let is_dir = zg
                            .get(zid)?
                            .as_ref()?
                            .2
                            .as_ref()
                            .is_some_and(|e| e.1);
                        Some(i64::from(is_dir))
                    }
                    ("HostFiles", "copyZipEntry") => {
                        let zid = args[0] as usize;
                        let th = handle_of(args[1])? as usize;
                        let target = paths_c.lock().unwrap().get(th)?.clone()?;
                        let zg = zips_c.lock().unwrap();
                        let body = &zg.get(zid)?.as_ref()?.2.as_ref()?.2;
                        std::fs::write(target, body).ok()?;
                        Some(body.len() as i64)
                    }
                    ("HostFiles", "closeZip") => {
                        let zid = args[0] as usize;
                        if let Some(z) = zips_c.lock().unwrap().get_mut(zid) {
                            *z = None;
                        }
                        Some(0)
                    }
                    _ => None,
                }
            }),
        )
        .unwrap();

        let status = in_one_arena(|| {
            let a0 = string(utf8_file.to_str().unwrap());
            let a1 = string(zip_file.to_str().unwrap());
            let a2 = string(copy_out.to_str().unwrap());
            let a3 = string(zip_out.to_str().unwrap());
            let args_arr = object_array(&[a0, a1, a2, a3]);
            let (status, _) = module
                .call("DiffTest", "main", "([Ljava/lang/String;)V", &[args_arr])
                .unwrap();
            status
        });
        assert_eq!(status, 0, "AOT status was {status}");
        let aot_out = printed.lock().unwrap().clone();
        assert_eq!(aot_out, jvm_out);
    }

    #[test]
    fn exports_reload_listeners_and_host_streams_when_filtered_by_exported() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let stub_cls = dir.path().join("stub_classes");
        let mod_cls = dir.path().join("mod_classes");
        std::fs::create_dir_all(src_dir.join("net/minecraft/server/packs/resources")).unwrap();
        std::fs::create_dir_all(src_dir.join("net/minecraft/util/profiling")).unwrap();
        std::fs::create_dir_all(&stub_cls).unwrap();
        std::fs::create_dir_all(&mod_cls).unwrap();

        let java_bin = std::env::var_os("PUMPKIN_JAVA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("java"));
        let javac_bin = java_bin.with_file_name("javac");

        let rm_java = src_dir.join("net/minecraft/server/packs/resources/ResourceManager.java");
        let prl_java =
            src_dir.join("net/minecraft/server/packs/resources/PreparableReloadListener.java");
        let pf_java = src_dir.join("net/minecraft/util/profiling/ProfilerFiller.java");
        let listener_java = src_dir.join("ModDataReloader.java");

        std::fs::write(
            &rm_java,
            "package net.minecraft.server.packs.resources;\nimport java.util.Map;\nimport java.util.function.Predicate;\npublic interface ResourceManager {\n    Map<String, Object> listResources(String prefix, Predicate<String> filter);\n}\n",
        )
        .unwrap();
        std::fs::write(
            &prl_java,
            "package net.minecraft.server.packs.resources;\nimport java.util.concurrent.*;\nimport net.minecraft.util.profiling.ProfilerFiller;\npublic interface PreparableReloadListener {\n    interface PreparationBarrier {}\n    CompletableFuture<Void> reload(PreparationBarrier b, ResourceManager m, ProfilerFiller p1, ProfilerFiller p2, Executor e1, Executor e2);\n}\n",
        )
        .unwrap();
        std::fs::write(
            &pf_java,
            "package net.minecraft.util.profiling; public interface ProfilerFiller {}",
        )
        .unwrap();
        // A sync listener (which defines onResourceManagerReload without reload)
        // calling ResourceManager triggers STREAM_MODELS + reload forwarder synthesis.
        std::fs::write(
            &listener_java,
            "import net.minecraft.server.packs.resources.ResourceManager;\npublic class ModDataReloader {\n    public int count;\n    public static ModDataReloader create() { return new ModDataReloader(); }\n    public void onResourceManagerReload(ResourceManager manager) {\n        if (manager != null) { count = manager.listResources(\"data\", null).size(); }\n    }\n}\n",
        )
        .unwrap();

        let stub_out = std::process::Command::new(&javac_bin)
            .args(["-d"])
            .arg(&stub_cls)
            .args([&rm_java, &prl_java, &pf_java])
            .output()
            .unwrap();
        assert!(
            stub_out.status.success(),
            "stub javac failed: {}",
            String::from_utf8_lossy(&stub_out.stderr)
        );
        let mod_out = std::process::Command::new(&javac_bin)
            .args(["-cp"])
            .arg(&stub_cls)
            .args(["-d"])
            .arg(&mod_cls)
            .arg(&listener_java)
            .output()
            .unwrap();
        assert!(
            mod_out.status.success(),
            "mod javac failed: {}",
            String::from_utf8_lossy(&mod_out.stderr)
        );

        let bytes = std::fs::read(mod_cls.join("ModDataReloader.class")).unwrap();
        let exported: std::collections::BTreeSet<String> =
            ["ModDataReloader".to_owned()].into_iter().collect();
        let entrypoints: std::collections::BTreeSet<String> =
            ["ModDataReloader".to_owned()].into_iter().collect();
        let compiled = super::compile_woven(
            &[bytes],
            Some(&exported),
            &[],
            &entrypoints,
            None,
        )
        .unwrap();

        let has_export = |class: &str, name: &str, desc: &str| {
            compiled
                .exports
                .iter()
                .any(|e| e.class == class && e.name == name && e.descriptor == desc)
        };
        assert!(
            has_export(
                "ModDataReloader",
                "reload",
                "(Lnet/minecraft/server/packs/resources/PreparableReloadListener$PreparationBarrier;Lnet/minecraft/server/packs/resources/ResourceManager;Lnet/minecraft/util/profiling/ProfilerFiller;Lnet/minecraft/util/profiling/ProfilerFiller;Ljava/util/concurrent/Executor;Ljava/util/concurrent/Executor;)Ljava/util/concurrent/CompletableFuture;",
            ),
            "missing synthesized reload export: {:?}",
            compiled
                .exports
                .iter()
                .map(|e| (&e.class, &e.name, &e.descriptor))
                .collect::<Vec<_>>()
        );
        for (name, desc) in [
            ("openHandle", "(I)Ljava/io/InputStream;"),
            ("openReader", "(I)Ljava/io/BufferedReader;"),
            ("newLinkedHashMap", "()Ljava/util/Map;"),
            ("mapPut", "(Ljava/util/Map;Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;"),
        ] {
            assert!(
                has_export("pumpkin/library/HostStreams", name, desc),
                "missing HostStreams.{name}{desc}"
            );
        }
    }

    #[test]
    fn differential_kotlin_stdlib_strings_collections_and_unsigned() {
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;

        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let cls_dir = dir.path().join("classes");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&cls_dir).unwrap();

        let java_src = r##"
import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.HashSet;
import java.util.LinkedHashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;

public class StdlibDiffTest {
    public static String runAll() {
        StringBuilder sb = new StringBuilder();

        // String runtime ops: lastIndexOf(String, int), lastIndexOf(int, int), compareToIgnoreCase
        String s = "ababa/cobblemon/pikachu.json";
        sb.append(s.lastIndexOf("/", 20)).append('|')
          .append(s.lastIndexOf("/", 5)).append('|')
          .append(s.lastIndexOf("a", 0)).append('|')
          .append(s.lastIndexOf("missing", 10)).append('|')
          .append(s.lastIndexOf("", 10)).append('|')
          .append(s.lastIndexOf('a', 3)).append('|')
          .append(s.lastIndexOf('z', 20)).append('|')
          .append("AbC".compareToIgnoreCase("abc")).append('|')
          .append(Integer.signum("abc".compareToIgnoreCase("ABD"))).append('|')
          .append(Integer.signum("_".compareToIgnoreCase("a"))).append('|')
          .append("Flab\u00e9b\u00e9".toLowerCase()).append('|')
          .append("Flab\u00e9b\u00e9".toUpperCase()).append('|')
          .append("Flab\u00e9b\u00e9".equalsIgnoreCase("FLAB\u00c9B\u00c9")).append('|')
          .append("Nidoran\u2640".toLowerCase()).append('|')
          .append(Integer.signum("Flab\u00e9b\u00e9".compareToIgnoreCase("FLAB\u00c9B\u00c9"))).append('\n');

        // String.regionMatches & getChars & StringBuilder.append(CharSequence[, start, end])
        sb.append("cobblemon:pikachu".regionMatches(10, "PIKACHU", 0, 4)).append('|')
          .append("cobblemon:pikachu".regionMatches(true, 10, "PIKACHU", 0, 4)).append('|')
          .append("cobblemon:pikachu".regionMatches(true, -1, "cob", 0, 2)).append('|');
        char[] dst = new char[6];
        "pikachu".getChars(1, 5, dst, 1);
        sb.append(dst[0] == 0).append('|').append(dst[1]).append(dst[4]).append('|');
        CharSequence cs = new StringBuilder("xyz123");
        sb.append(cs).append('|');
        sb.append(cs, 1, 4).append('\n');

        // Character, Integer/Long radix & unsigned, Float.min
        sb.append(Character.toLowerCase('Z')).append('|')
          .append(Character.toUpperCase('m')).append('|')
          .append(Character.toTitleCase('k')).append('|')
          .append(Character.isDigit('7')).append('|')
          .append(Character.isUpperCase('A')).append('|')
          .append(Character.isLowerCase('a')).append('|')
          .append(Character.isTitleCase('A')).append('|')
          .append(Character.isLetter('q')).append('|')
          .append(Character.isLetterOrDigit('9')).append('|')
          .append(Character.isJavaIdentifierStart('_')).append('|')
          .append(Character.isJavaIdentifierPart('$')).append('|')
          .append(Character.isISOControl('\n')).append('|')
          .append(Character.isISOControl('a')).append('\n');

        sb.append(Integer.toHexString(-1)).append('|')
          .append(Integer.toString(255, 16)).append('|')
          .append(Integer.toString(-2147483648, 10)).append('|')
          .append(Long.toString(-9223372036854775808L, 16)).append('|')
          .append(Long.parseLong("-ff", 16)).append('|')
          .append(Integer.divideUnsigned(-2, 3)).append('|')
          .append(Integer.remainderUnsigned(-2, 3)).append('|')
          .append(Long.divideUnsigned(-2L, 3L)).append('|')
          .append(Long.remainderUnsigned(-2L, 3L)).append('|')
          .append(Float.floatToRawIntBits(Float.min(0.0f, -0.0f))).append('|')
          .append(Float.isNaN(Float.min(Float.NaN, 1.0f))).append('\n');

        // HashSet(Collection), LinkedHashSet(Collection), List.add(int, E), List.removeLast, containsAll, trim/ensure
        List<String> list = new ArrayList<>();
        list.add("a");
        list.add("c");
        list.add(1, "b");
        ((ArrayList<String>) list).ensureCapacity(16);
        ((ArrayList<String>) list).trimToSize();
        HashSet<String> hs = new HashSet<>(list);
        LinkedHashSet<String> lhs = new LinkedHashSet<>(list);
        sb.append(list.toString()).append('|')
          .append(lhs.toString()).append('|')
          .append(hs.containsAll(list)).append('|')
          .append(list.containsAll(Arrays.asList("a", "d"))).append('|')
          .append(list.removeLast()).append('|')
          .append(list.toString()).append('\n');

        // Map.remove(K, V) & Map.replace(K, V)
        Map<String, Integer> map = new LinkedHashMap<>();
        map.put("x", 10);
        map.put("y", null);
        sb.append(map.remove("x", 99)).append('|')
          .append(map.remove("x", 10)).append('|')
          .append(map.remove("missing", null)).append('|')
          .append(map.remove("y", null)).append('|')
          .append(map.replace("x", 1)).append('|')
          .append(map.put("z", 5)).append('|')
          .append(map.replace("z", 7)).append('|')
          .append(map.get("z")).append('\n');

        // Arrays.equals / hashCode / copyOf / copyOfRange / toString
        int[] nums = {1, 2, 3};
        int[] grown = Arrays.copyOf(nums, 5);
        Object[] objs = {"p", "q", "r", "s"};
        Object[] sliced = Arrays.copyOfRange(objs, 1, 3);
        sb.append(Arrays.equals(new Object[]{"a", null}, new Object[]{"a", null})).append('|')
          .append(Arrays.equals(new char[]{'a', 'b'}, new char[]{'a', 'b'})).append('|')
          .append(Arrays.hashCode(nums)).append('|')
          .append(Arrays.hashCode(new long[]{1L, -2L})).append('|')
          .append(Arrays.hashCode(new boolean[]{true, false})).append('|')
          .append(Arrays.toString(grown)).append('|')
          .append(Arrays.toString(sliced)).append('\n');

        // Appendable & CharSequence casts, instanceof, and Appendable.append
        Object sbObj = new StringBuilder();
        Object intObj = Integer.valueOf(42);
        Object strObj = "abc";
        sb.append(sbObj instanceof Appendable).append('|')
          .append(intObj instanceof Appendable).append('|')
          .append(strObj instanceof CharSequence).append('|')
          .append(sbObj instanceof CharSequence).append('|')
          .append(intObj instanceof CharSequence).append('|');
        try {
            CharSequence bad = (CharSequence) intObj;
            sb.append("no-cce:").append(bad);
        } catch (ClassCastException e) {
            sb.append("cce");
        }
        sb.append('|');
        try {
            Appendable app = (Appendable) sbObj;
            app.append("hello").append("world!", 1, 5).append('?');
            sb.append(((StringBuilder) app).toString()).append('|');
            java.io.StringWriter sw = new java.io.StringWriter();
            Appendable swApp = sw;
            swApp.append("xy").append("0123", 1, 3).append('z');
            sb.append(sw.toString());
        } catch (Exception e) {
            sb.append("err");
        }
        sb.append('\n');

        return sb.toString();
    }

    public static void main(String[] args) {
        System.out.print(runAll());
    }
}
"##;

        let java_path = src_dir.join("StdlibDiffTest.java");
        std::fs::write(&java_path, java_src).unwrap();

        let java_bin = std::env::var_os("PUMPKIN_JAVA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("java"));
        let javac_bin = java_bin.with_file_name("javac");

        let compile = std::process::Command::new(&javac_bin)
            .arg("--release")
            .arg("21")
            .arg("-d")
            .arg(&cls_dir)
            .arg(&java_path)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "javac failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );

        let jvm = std::process::Command::new(&java_bin)
            .arg("-cp")
            .arg(&cls_dir)
            .arg("StdlibDiffTest")
            .output()
            .unwrap();
        assert!(
            jvm.status.success(),
            "java failed: {}",
            String::from_utf8_lossy(&jvm.stderr)
        );
        let jvm_out = String::from_utf8(jvm.stdout).unwrap();
        let escaped = jvm_out
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        let verifier_path = src_dir.join("StdlibVerifier.java");
        std::fs::write(
            &verifier_path,
            format!(
                "public class StdlibVerifier {{\n    public static int check() {{\n        return StdlibDiffTest.runAll().equals(\"{escaped}\") ? 1 : 0;\n    }}\n}}\n"
            ),
        )
        .unwrap();
        let compile_v = std::process::Command::new(&javac_bin)
            .arg("--release")
            .arg("21")
            .arg("-cp")
            .arg(&cls_dir)
            .arg("-d")
            .arg(&cls_dir)
            .arg(&verifier_path)
            .output()
            .unwrap();
        assert!(
            compile_v.status.success(),
            "verifier javac failed: {}",
            String::from_utf8_lossy(&compile_v.stderr)
        );

        let class_bytes: Vec<Vec<u8>> = [
            "StdlibDiffTest.class",
            "StdlibVerifier.class",
        ]
        .into_iter()
        .map(|name| std::fs::read(cls_dir.join(name)).unwrap())
        .collect();
        let exported: std::collections::BTreeSet<String> = [
            "StdlibDiffTest".to_owned(),
            "StdlibVerifier".to_owned(),
        ]
        .into_iter()
        .collect();
        let compiled = super::compile_classes(&class_bytes, Some(&exported)).unwrap();
        let object_path = dir.path().join("stdlib.o");
        let library_path = dir.path().join("stdlib.so");
        std::fs::write(&object_path, &compiled.object).unwrap();
        super::link_module(&object_path, &library_path).unwrap();
        // SAFETY: freshly linked from compiled module object.
        let module = unsafe { libloading::Library::new(&library_path) }.unwrap();
        let export = compiled
            .exports
            .iter()
            .find(|e| e.class == "StdlibVerifier" && e.name == "check")
            .expect("StdlibVerifier.check exported");
        // SAFETY: `check()I` takes no arguments and returns one i32 word.
        let entry: libloading::Symbol<'_, Entry> =
            unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
        let mut out = 0;
        // SAFETY: empty args slice, valid output slot.
        let status = unsafe { entry([].as_ptr(), &raw mut out) };
        assert_eq!(status, 0, "AOT status was {status}");
        assert_eq!(out, 1, "AOT StdlibDiffTest.runAll() differed from HotSpot Java 25: {jvm_out}");
    }

    #[test]
    fn exception_rethrow_from_catch_and_after_try_does_not_loop() {
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let cls_dir = dir.path().join("cls");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&cls_dir).unwrap();
        let java_src = r#"
public class ExceptionFlowTest {
    static String wrap(String s) {
        try {
            throw new IllegalArgumentException(s);
        } catch (Exception e) {
            throw new IllegalStateException("wrapped:" + s, e);
        }
    }

    static void throwAfterTry() {
        try {
            if (Boolean.parseBoolean("false")) {
                throw new IllegalArgumentException("no");
            }
        } catch (Exception ignored) {
        }
        throw new IllegalArgumentException("after");
    }

    public static int check() {
        try {
            wrap("ok");
            return 10;
        } catch (IllegalStateException e) {
            if (!"wrapped:ok".equals(e.getMessage())) {
                return 11;
            }
        }
        try {
            throwAfterTry();
            return 12;
        } catch (IllegalArgumentException e) {
            if (!"after".equals(e.getMessage())) {
                return 13;
            }
        }
        return shapes();
    }

    // Every other class is `Marked`: too many separate ids to compare one by one.
    interface Marked {}
    static abstract class Shape { abstract int value(); }
    static class S0 extends Shape { int value() { return 1; } }
    static class S1 extends Shape implements Marked { int value() { return 2; } }
    static class S2 extends Shape { int value() { return 4; } }
    static class S3 extends Shape implements Marked { int value() { return 8; } }
    static class S4 extends Shape { int value() { return 16; } }
    static class S5 extends Shape implements Marked { int value() { return 32; } }
    static class S6 extends Shape { int value() { return 64; } }
    static class S7 extends Shape implements Marked { int value() { return 128; } }
    static class S8 extends Shape { int value() { return 256; } }
    static class S9 extends Shape implements Marked { int value() { return 512; } }

    static int shapes() {
        Object[] all = {new S0(), new S1(), new S2(), new S3(), new S4(), new S5(), new S6(), new S7(), new S8(), new S9(), "text", new Shape[0], null};
        int marked = 0, values = 0, refused = 0;
        for (Object one : all) {
            if (one instanceof Marked) marked += ((Shape) one).value();
            if (one instanceof Shape shape) values += shape.value();
            try {
                Marked cast = (Marked) one;
            } catch (ClassCastException e) {
                refused++;
            }
        }
        if (marked != 0b1010101010) return 14;
        if (values != 0b1111111111) return 15;
        return refused == 7 ? 1 : 16;
    }
}
"#;
        let java_path = src_dir.join("ExceptionFlowTest.java");
        std::fs::write(&java_path, java_src).unwrap();
        let java_bin = std::env::var_os("PUMPKIN_JAVA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("java"));
        let javac_bin = java_bin.with_file_name("javac");
        let compile = std::process::Command::new(&javac_bin)
            .args(["--release", "21", "-d"])
            .arg(&cls_dir)
            .arg(&java_path)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "javac failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let mut classes: Vec<_> = std::fs::read_dir(&cls_dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        classes.sort();
        let class_bytes: Vec<_> = classes.iter().map(|path| std::fs::read(path).unwrap()).collect();
        let exported: std::collections::BTreeSet<String> = ["ExceptionFlowTest".to_owned()].into_iter().collect();
        let compiled = super::compile_classes(&class_bytes, Some(&exported)).unwrap();
        let object_path = dir.path().join("exc.o");
        let library_path = dir.path().join("exc.so");
        std::fs::write(&object_path, &compiled.object).unwrap();
        super::link_module(&object_path, &library_path).unwrap();
        // SAFETY: freshly linked from compiled module object.
        let module = unsafe { libloading::Library::new(&library_path) }.unwrap();
        let export = compiled
            .exports
            .iter()
            .find(|e| e.class == "ExceptionFlowTest" && e.name == "check")
            .expect("ExceptionFlowTest.check exported");
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        // SAFETY: `check()I` takes no arguments and returns one i32 word widened to i64.
        let entry: libloading::Symbol<'_, Entry> =
            unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
        let mut out: i64 = 0;
        // SAFETY: empty args slice, valid output slot.
        let status = unsafe { entry([].as_ptr(), &raw mut out) };
        assert_eq!(status, 0, "AOT status was {status}");
        assert_eq!(out, 1, "unexpected check result: {out}");
    }

    #[test]
    fn gson_bindings_polymorphic_subclasses_and_no_arg_constructor() {
        use std::fmt::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let src_dir = dir.path().join("src");
        let stub_dir = dir.path().join("stubs");
        let cls_dir = dir.path().join("cls");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&stub_dir).unwrap();
        std::fs::create_dir_all(&cls_dir).unwrap();

        let java_bin = std::env::var_os("PUMPKIN_JAVA")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("java"));
        let javac_bin = java_bin.with_file_name("javac");
        let stub_files = [
            (
                "com/google/gson/JsonElement.java",
                r#"package com.google.gson;
public abstract class JsonElement {
    public JsonObject getAsJsonObject() { return null; }
    public String getAsString() { return null; }
}
"#,
            ),
            (
                "com/google/gson/JsonObject.java",
                r#"package com.google.gson;
public final class JsonObject extends JsonElement {
    public JsonElement get(String memberName) { return null; }
}
"#,
            ),
            (
                "com/google/gson/JsonDeserializationContext.java",
                r#"package com.google.gson;
import java.lang.reflect.Type;
public interface JsonDeserializationContext {
    <T> T deserialize(JsonElement json, Type typeOfT);
}
"#,
            ),
            (
                "com/google/gson/JsonDeserializer.java",
                r#"package com.google.gson;
import java.lang.reflect.Type;
public interface JsonDeserializer<T> {
    T deserialize(JsonElement json, Type typeOfT, JsonDeserializationContext context);
}
"#,
            ),
            (
                "com/google/gson/Gson.java",
                r#"package com.google.gson;
public final class Gson {
    public <T> T fromJson(String json, Class<T> classOfT) { return null; }
    public String toJson(Object src) { return null; }
}
"#,
            ),
            (
                "com/google/gson/TypeAdapterFactory.java",
                r#"package com.google.gson;
public interface TypeAdapterFactory {}
"#,
            ),
            (
                "net/minecraft/util/LowerCaseEnumTypeAdapterFactory.java",
                r#"package net.minecraft.util;
import com.google.gson.TypeAdapterFactory;
public class LowerCaseEnumTypeAdapterFactory implements TypeAdapterFactory {
    public LowerCaseEnumTypeAdapterFactory() {}
}
"#,
            ),
            (
                "com/google/gson/GsonBuilder.java",
                r#"package com.google.gson;
import java.lang.reflect.Type;
public final class GsonBuilder {
    public GsonBuilder registerTypeAdapter(Type type, Object typeAdapter) { return this; }
    public GsonBuilder registerTypeAdapterFactory(TypeAdapterFactory factory) { return this; }
    public Gson create() { return null; }
}
"#,
            ),
        ];
        let mut stub_paths = Vec::new();
        for (rel, content) in stub_files {
            let p = stub_dir.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, content).unwrap();
            stub_paths.push(p);
        }
        let compile_stubs = std::process::Command::new(&javac_bin)
            .args(["--release", "21", "-d"])
            .arg(&stub_dir)
            .args(&stub_paths)
            .output()
            .unwrap();
        assert!(
            compile_stubs.status.success(),
            "stub javac failed: {}",
            String::from_utf8_lossy(&compile_stubs.stderr)
        );

        let files: Vec<(&str, String)> = vec![
            ("PolyBase.java", "public interface PolyBase {}\n".to_owned()),
            (
                "PolyMid.java",
                "public abstract class PolyMid implements PolyBase { public String tag; }\n".to_owned(),
            ),
            (
                "PolySub.java",
                "public class PolySub extends PolyMid { public int count; public PolySub() {} }\n".to_owned(),
            ),
            (
                "PolySub2.java",
                "public class PolySub2 extends PolySub { public String extra; public PolySub2() {} public PolySub2(String tag, java.util.UUID id) { this.tag = tag; this.extra = id.toString(); } }\n".to_owned(),
            ),
            (
                "PolyColor.java",
                "public enum PolyColor { LIME_GREEN, BRIGHT_RED }\n".to_owned(),
            ),
            (
                "PolyRawBox.java",
                "public class PolyRawBox<T> { public String label; public PolyRawBox(String label) { this.label = label; } }\n".to_owned(),
            ),
            (
                "PolyOne.java",
                "public class PolyOne { public final String tag; public PolyOne(String tag) { this.tag = tag; } }\n".to_owned(),
            ),
            (
                "PolyTwo.java",
                "public class PolyTwo { public final String tag; public PolyTwo(String a, String b) { this.tag = a + b; } }\n".to_owned(),
            ),
            (
                "PolyHolder.java",
                r#"import java.util.EnumSet;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Set;
import java.util.UUID;
import com.google.gson.JsonObject;
public class PolyHolder {
    public PolyBase nested;
    public List<PolyBase> items;
    public HashMap<String, Integer> scores;
    public HashSet<String> tags;
    public JsonObject raw;
    public Set<PolyRawBox<?>> boxes;
    public PolyColor color;
    public EnumSet<PolyColor> palette;
    public PolySub[] subs;
    public PolySub[] emptySubs;
    public UUID id;
    public PolyHolder() {}
}
"#
                .to_owned(),
            ),
        ];
        let mut extra_files: Vec<(String, String)> = Vec::new();
        for i in 0..70 {
            extra_files.push((
                format!("PolyExtra{i}.java"),
                format!("public class PolyExtra{i} extends PolyMid {{ public int v; public PolyExtra{i}() {{}} }}\n"),
            ));
        }
        let mut reg_src = String::from(
            r#"
import java.util.HashMap;
public class PolyRegistry {
    static final HashMap<String, Class<? extends PolyBase>> TYPES = new HashMap<>();
    static {
        TYPES.put("sub", PolySub.class);
        TYPES.put("sub2", PolySub2.class);
"#,
        );
        for i in 0..70 {
            writeln!(reg_src, "        TYPES.put(\"e{i}\", PolyExtra{i}.class);").unwrap();
        }
        reg_src.push_str(
            r#"
    }
    public static Class<?> lookup(String kind) { return TYPES.get(kind); }
    public static Object makeNoArg(Class<?> c) throws Exception { return c.getConstructor().newInstance(); }
    public static Object makeDeclared(Class<?> c) throws Exception { return c.getDeclaredConstructor().newInstance(); }
    public static Object makeWith(Class<?> c, String tag, java.util.UUID id) throws Exception {
        java.lang.reflect.Constructor<?> made = c.getConstructor(String.class, java.util.UUID.class);
        return made == null ? null : made.newInstance(tag, id);
    }
    // As Cobblemon opens a store: two parameters, or one.
    public static Object makeEither(Class<?> c, String tag) throws Exception {
        try {
            return c.getConstructor(String.class, String.class).newInstance(tag, tag);
        } catch (NoSuchMethodException missing) {
            return c.getConstructor(String.class).newInstance(tag);
        }
    }
}
"#,
        );
        let adapter_src = r#"
import com.google.gson.*;
import java.lang.reflect.Type;
public class PolyAdapter implements JsonDeserializer<PolyBase> {
    @Override
    public PolyBase deserialize(JsonElement json, Type type, JsonDeserializationContext ctx) {
        String kind = json.getAsJsonObject().get("kind").getAsString();
        return ctx.deserialize(json, PolyRegistry.lookup(kind));
    }
}
"#;
        let box_adapter_src = r#"
import com.google.gson.*;
import java.lang.reflect.Type;
public class PolyRawBoxAdapter implements JsonDeserializer<PolyRawBox<?>> {
    @Override
    public PolyRawBox<?> deserialize(JsonElement json, Type type, JsonDeserializationContext ctx) {
        return new PolyRawBox<>("raw:" + json.getAsString());
    }
}
"#;
        let test_src = r#"
import com.google.gson.*;
import java.util.UUID;
import net.minecraft.util.LowerCaseEnumTypeAdapterFactory;
class PolyPassed { java.util.Map<Integer, PolyKind> kinds; }
enum PolyKind { LOW, HIGH }
class PolyHelper {
    static <T> T read(String json, Class<T> type) { return new Gson().fromJson(json, type); }
    static int load() { return read("{\"kinds\":{\"-9\":\"LOW\",\"8\":\"HIGH\"}}", PolyPassed.class).kinds.get(-9) == PolyKind.LOW ? 1 : 0; }
}
class PolyMade {
    int num = 1;
    String name = "x", none = null;
    java.util.List<String> types = java.util.List.of("a");
    java.util.Map<String, Integer> stats = new java.util.LinkedHashMap<>();
    float height = 7f / 10;
    Integer max = 3;
    static String json() { PolyMade made = new PolyMade(); made.stats.put("hp", 45); return new Gson().toJson(made); }
}
public class PolyGsonTest {
    static int checkSeq(CharSequence a, CharSequence b, CharSequence empty) {
        if (a.length() != 4 || a.charAt(1) != 'b') return 30;
        if (!"bc".equals(a.subSequence(1, 3).toString())) return 31;
        if (a.isEmpty() || !empty.isEmpty()) return 32;
        if (b.length() != 2 || b.charAt(1) != 'y') return 33;
        if (!"X".equals(b.subSequence(0, 1).toString()) || !"Xy".equals(b.toString())) return 34;
        return 0;
    }

    public static int check() throws Exception {
        Gson gson = new GsonBuilder().registerTypeAdapter(PolyBase.class, new PolyAdapter()).create();
        PolyBase p1 = gson.fromJson("{\"kind\":\"sub\",\"tag\":\"t1\",\"count\":7}", PolyBase.class);
        if (!(p1 instanceof PolySub s1) || !"t1".equals(s1.tag) || s1.count != 7) return 10;
        PolyBase p2 = gson.fromJson("{\"kind\":\"sub2\",\"tag\":\"t2\",\"count\":9,\"extra\":\"ok\"}", PolyBase.class);
        if (!(p2 instanceof PolySub2 s2) || !"t2".equals(s2.tag) || s2.count != 9 || !"ok".equals(s2.extra)) return 11;
        if (!PolyMade.json().equals("{\"num\":1,\"name\":\"x\",\"types\":[\"a\"],\"stats\":{\"hp\":45},\"height\":0.7,\"max\":3}")) return 81;
        if (PolyHelper.load() != 1) return 82;
        Object[] texts = {"p1", PolyKind.HIGH};
        @SuppressWarnings("unchecked") Comparable<Object> first = (Comparable<Object>) texts[0];
        if (first.compareTo("p2") >= 0 || !(texts[1] instanceof Comparable)) return 83;
        String dumped = gson.toJson(s2);
        PolySub2 roundtrip = gson.fromJson(dumped, PolySub2.class);
        if (!"t2".equals(roundtrip.tag) || roundtrip.count != 9 || !"ok".equals(roundtrip.extra)) return 12;
        PolyBase p70 = gson.fromJson("{\"kind\":\"e69\",\"tag\":\"chunk\",\"v\":42}", PolyBase.class);
        if (!(p70 instanceof PolyExtra69 e69) || !"chunk".equals(e69.tag) || e69.v != 42) return 13;
        Object n1 = PolyRegistry.makeNoArg(PolySub.class);
        if (!(n1 instanceof PolySub)) return 14;
        Object n2 = PolyRegistry.makeDeclared(PolyExtra69.class);
        if (!(n2 instanceof PolyExtra69)) return 15;
        java.util.UUID made = new java.util.UUID(1L, 2L);
        if (!(PolyRegistry.makeWith(PolySub2.class, "with", made) instanceof PolySub2 w) || !"with".equals(w.tag) || !made.toString().equals(w.extra)) return 84;
        if (!(PolyRegistry.makeEither(PolyOne.class, "one") instanceof PolyOne one) || !"one".equals(one.tag)) return 85;
        if (!(PolyRegistry.makeEither(PolyTwo.class, "two") instanceof PolyTwo two) || !"twotwo".equals(two.tag)) return 86;
        String holderJson = "{\"nested\":{\"kind\":\"sub\",\"tag\":\"hn\",\"count\":3},"
            + "\"items\":[{\"kind\":\"sub2\",\"tag\":\"hi\",\"count\":4,\"extra\":\"item\"}],"
            + "\"scores\":{\"a\":5},"
            + "\"tags\":[\"t\"],"
            + "\"raw\":{\"k\":\"v\"}}";
        PolyHolder holder = gson.fromJson(holderJson, PolyHolder.class);
        if (!(holder.nested instanceof PolySub hn) || !"hn".equals(hn.tag) || hn.count != 3) return 16;
        if (holder.items == null || holder.items.size() != 1 || !(holder.items.get(0) instanceof PolySub2 hi) || !"item".equals(hi.extra)) return 17;
        if (holder.scores == null || !Integer.valueOf(5).equals(holder.scores.get("a"))) return 18;
        if (holder.tags == null || !holder.tags.contains("t")) return 19;
        if (holder.raw == null || !"v".equals(holder.raw.get("k").getAsString())) return 20;

        Gson richGson = new GsonBuilder()
            .registerTypeAdapter(PolyBase.class, new PolyAdapter())
            .registerTypeAdapter(PolyRawBox.class, new PolyRawBoxAdapter())
            .registerTypeAdapterFactory(new LowerCaseEnumTypeAdapterFactory())
            .create();
        String richJson = "{\"boxes\":[\"alpha\"],"
            + "\"color\":\"lime_green\","
            + "\"palette\":[\"bright_red\"],"
            + "\"subs\":[{\"kind\":\"sub\",\"tag\":\"arr\",\"count\":8}],"
            + "\"emptySubs\":null,"
            + "\"id\":\"12345678-1234-1234-1234-1234567890ab\"}";
        PolyHolder rich = richGson.fromJson(richJson, PolyHolder.class);
        if (rich.boxes == null || rich.boxes.size() != 1 || !"raw:alpha".equals(rich.boxes.iterator().next().label)) return 21;
        rich.boxes = null;
        if (rich.color != PolyColor.LIME_GREEN) return 22;
        if (rich.palette == null || !rich.palette.contains(PolyColor.BRIGHT_RED)) return 23;
        if (rich.subs == null || rich.subs.length != 1 || !"arr".equals(rich.subs[0].tag) || rich.subs[0].count != 8) return 24;
        if (rich.emptySubs != null) return 25;
        if (!UUID.fromString("12345678-1234-1234-1234-1234567890ab").equals(rich.id)) return 26;
        String richOut = richGson.toJson(rich);
        if (!richOut.contains("\"lime_green\"")) return 27;
        PolyHolder richRound = richGson.fromJson(richOut, PolyHolder.class);
        if (richRound.color != PolyColor.LIME_GREEN || richRound.subs == null || richRound.subs.length != 1 || richRound.subs[0].count != 8) return 28;
        if (!rich.id.equals(richRound.id)) return 29;
        int seqStatus = checkSeq("Abcd", new StringBuilder("Xy"), "");
        if (seqStatus != 0) return seqStatus;
        int helperStatus = checkKotlinHelpers((int) 'f', '9', '\u00A0', '\uD800', '\uDC00', "42", "2a", "-5");
        if (helperStatus != 0) return helperStatus;
        return 1;
    }

    static int checkKotlinHelpers(int codePoint, char ch, char sp, char hi, char lo, String s42, String s2a, String sm5) throws Exception {
        if (Character.digit(codePoint, 16) != 15) return 40;
        if (Character.digit(ch, 10) != 9) return 41;
        if (Character.digit('z', 10) != -1) return 42;
        if (!Character.isSpaceChar(sp) || Character.isSpaceChar('a')) return 43;
        if (!Character.isDefined('a') || Character.isDefined('\uFFFF')) return 44;
        if (!Character.isHighSurrogate(hi) || Character.isHighSurrogate(lo)) return 45;
        if (!Character.isLowSurrogate(lo) || !Character.isSurrogate(hi) || Character.isSurrogate('a')) return 46;
        if (!Character.isIdentifierIgnorable('\u200B') || Character.isIdentifierIgnorable('a')) return 47;
        if (Short.parseShort(s42) != 42 || Short.parseShort(s2a, 16) != 42) return 48;
        if (Byte.parseByte(sm5) != -5 || Byte.parseByte("7f", 16) != 127) return 49;

        java.util.concurrent.atomic.AtomicReference<String> ref = new java.util.concurrent.atomic.AtomicReference<>("a");
        if (!"a".equals(ref.get()) || !"a".equals(ref.getAndSet("b")) || !ref.compareAndSet("b", "c") || ref.compareAndSet("b", "d") || !"c".equals(ref.get())) return 50;
        java.util.concurrent.atomic.AtomicBoolean flag = new java.util.concurrent.atomic.AtomicBoolean(false);
        if (flag.get() || flag.getAndSet(true) || !flag.compareAndSet(true, false) || flag.compareAndSet(true, true) || flag.get()) return 51;

        String[] words = new String[] { "pear", "apple", "plum" };
        java.util.Arrays.sort(words);
        if (!"apple".equals(words[0]) || !"pear".equals(words[1]) || !"plum".equals(words[2])) return 52;
        java.util.Arrays.sort(words, (a, b) -> b.compareTo(a));
        if (!"plum".equals(words[0]) || !"pear".equals(words[1]) || !"apple".equals(words[2])) return 53;

        java.util.List<String> seqList = new java.util.ArrayList<>();
        seqList.add("first");
        seqList.add("third");
        seqList.add(1, "second");
        java.util.ListIterator<String> it = seqList.listIterator(seqList.size());
        if (!it.hasPrevious() || !"third".equals(it.previous()) || it.previousIndex() != 1) return 54;
        if (!"second".equals(it.previous()) || !"first".equals(it.previous()) || it.hasPrevious()) return 55;
        java.util.ListIterator<String> it0 = seqList.listIterator();
        if (!"first".equals(it0.next())) return 56;
        it0.set("FIRST");
        it0.add("inserted");
        if (!"second".equals(it0.next())) return 57;
        it0.remove();
        if (seqList.size() != 3 || !"FIRST".equals(seqList.get(0)) || !"inserted".equals(seqList.get(1)) || !"third".equals(seqList.get(2))) return 58;

        char[] fullChars = new char[] { 'o', 'k' };
        char[] subChars = new char[] { 'x', 'a', 'b', 'y' };
        if (!"ok".equals(new String(fullChars)) || !"ab".equals(new String(subChars, 1, 2))) return 59;
        if (Boolean.compare(false, true) >= 0 || Boolean.compare(true, true) != 0) return 60;

        java.util.OptionalInt optEmpty = java.util.OptionalInt.empty();
        java.util.OptionalInt optNine = java.util.OptionalInt.of(9);
        if (optEmpty.isPresent() || !optEmpty.isEmpty() || optEmpty.orElse(7) != 7) return 61;
        if (!optNine.isPresent() || optNine.getAsInt() != 9) return 62;

        java.util.concurrent.ConcurrentLinkedDeque<String> deque = new java.util.concurrent.ConcurrentLinkedDeque<>();
        deque.add("b");
        deque.addFirst("a");
        if (!"a".equals(deque.poll()) || !"b".equals(deque.poll()) || !deque.isEmpty()) return 63;
        deque.add("z");
        deque.clear();
        deque.addAll(seqList);
        if (deque.size() != 3 || !"FIRST".equals(deque.poll())) return 64;
        java.util.Queue<String> queue = new java.util.concurrent.ConcurrentLinkedQueue<>(seqList);
        if (queue.size() != 3 || !"FIRST".equals(queue.poll()) || !"inserted".equals(queue.peek())) return 64;

        Object newInst = PolySub.class.newInstance();
        if (!(newInst instanceof PolySub)) return 65;

        java.util.List<String> eqL1 = new java.util.ArrayList<>();
        eqL1.add("x"); eqL1.add("y");
        java.util.List<String> eqL2 = new java.util.ArrayList<>();
        eqL2.add("x"); eqL2.add("y");
        java.util.List<String> eqL3 = new java.util.ArrayList<>();
        eqL3.add("y"); eqL3.add("x");
        if (!eqL1.equals(eqL2) || eqL1.equals(eqL3) || eqL1.hashCode() != eqL2.hashCode()) return 66;
        java.util.List<java.util.List<String>> nested1 = new java.util.ArrayList<>();
        nested1.add(eqL1);
        java.util.List<java.util.List<String>> nested2 = new java.util.ArrayList<>();
        nested2.add(eqL2);
        if (!nested1.equals(nested2) || nested1.hashCode() != nested2.hashCode()) return 67;

        java.util.Set<String> eqS1 = new java.util.LinkedHashSet<>();
        eqS1.add("a"); eqS1.add("b");
        java.util.Set<String> eqS2 = new java.util.HashSet<>();
        eqS2.add("b"); eqS2.add("a");
        if (!eqS1.equals(eqS2) || eqS1.hashCode() != eqS2.hashCode()) return 68;

        java.util.Map<String, String> eqM1 = new java.util.LinkedHashMap<>();
        eqM1.put("k", "v"); eqM1.put("n", null);
        java.util.Map<String, String> eqM2 = new java.util.HashMap<>();
        eqM2.put("n", null); eqM2.put("k", "v");
        if (!eqM1.equals(eqM2) || eqM1.hashCode() != eqM2.hashCode()) return 69;
        if (!eqM1.keySet().equals(eqM2.keySet()) || eqM1.keySet().hashCode() != eqM2.keySet().hashCode()) return 70;
        java.util.Map.Entry<String, String> e1 = null;
        for (java.util.Map.Entry<String, String> entry : eqM1.entrySet()) {
            if ("k".equals(entry.getKey())) e1 = entry;
        }
        java.util.Map.Entry<String, String> e2 = null;
        for (java.util.Map.Entry<String, String> entry : eqM2.entrySet()) {
            if ("k".equals(entry.getKey())) e2 = entry;
        }
        if (e1 == null || e2 == null || !e1.equals(e2) || e1.hashCode() != e2.hashCode()) return 71;
        java.util.concurrent.ThreadLocalRandom random = java.util.concurrent.ThreadLocalRandom.current();
        java.util.Random asRandom = random;
        if (random != java.util.concurrent.ThreadLocalRandom.current()) return 72;
        for (int i = 0; i < 200; i++) {
            int inRange = random.nextInt(-3, 4);
            if (inRange < -3 || inRange >= 4 || asRandom.nextInt(5) >= 5) return 73;
            long wide = random.nextLong(-7L, 6L);
            if (wide < -7 || wide >= 6 || random.nextLong(9L) >= 9 || random.nextLong(9L) < 0) return 74;
            double real = random.nextDouble(2.0, 3.0);
            if (real < 2 || real >= 3 || random.nextDouble(0.5) >= 0.5) return 75;
        }
        double one = sm5.length() - 1.0;
        if (Math.nextAfter(one, 2.0) != Math.nextUp(one) || Math.nextAfter(one, -2.0) != Math.nextDown(one)) return 76;
        if (Math.nextAfter(one, one) != one || Math.nextAfter(one - one, -1.0) != -Double.MIN_VALUE) return 77;
        if (Math.nextAfter((float) one, 2.0) != 1.0000001f || Math.nextAfter(-(float) one, 0.0) != -0.99999994f) return 78;
        if (!Double.isNaN(Math.nextAfter(Double.NaN, one))) return 79;
        Comparable[] naturals = {Integer.valueOf(3), "b", Long.valueOf(3), Short.valueOf((short) 3), Boolean.TRUE, 'b', 3.0};
        Object[] lesser = {Integer.valueOf(2), "a", Long.valueOf(2), Short.valueOf((short) 2), Boolean.FALSE, 'a', 2.0};
        for (int i = 0; i < naturals.length; i++) {
            if (naturals[i].compareTo(lesser[i]) <= 0 || naturals[i].compareTo(naturals[i]) != 0) return 80;
        }
        return 0;
    }
}
"#;
        let mut all_paths = Vec::new();
        for (name, content) in files {
            let p = src_dir.join(name);
            std::fs::write(&p, content).unwrap();
            all_paths.push(p);
        }
        for (name, content) in extra_files {
            let p = src_dir.join(name);
            std::fs::write(&p, content).unwrap();
            all_paths.push(p);
        }
        for (name, content) in [
            ("PolyRegistry.java", reg_src.as_str()),
            ("PolyAdapter.java", adapter_src),
            ("PolyRawBoxAdapter.java", box_adapter_src),
            ("PolyGsonTest.java", test_src),
        ] {
            let p = src_dir.join(name);
            std::fs::write(&p, content).unwrap();
            all_paths.push(p);
        }
        let compile = std::process::Command::new(&javac_bin)
            .args(["--release", "21", "-cp"])
            .arg(&stub_dir)
            .arg("-d")
            .arg(&cls_dir)
            .args(&all_paths)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "test javac failed: {}",
            String::from_utf8_lossy(&compile.stderr)
        );
        let mut class_bytes = Vec::new();
        for entry in std::fs::read_dir(&cls_dir).unwrap() {
            let p = entry.unwrap().path();
            if p.extension().is_some_and(|e| e == "class") {
                class_bytes.push(std::fs::read(p).unwrap());
            }
        }
        let exported: std::collections::BTreeSet<String> = ["PolyGsonTest".to_owned()].into_iter().collect();
        let compiled = super::compile_classes(&class_bytes, Some(&exported)).unwrap();
        let object_path = dir.path().join("polygson.o");
        let library_path = dir.path().join("polygson.so");
        std::fs::write(&object_path, &compiled.object).unwrap();
        super::link_module(&object_path, &library_path).unwrap();
        // SAFETY: freshly linked from compiled module object.
        let module = unsafe { libloading::Library::new(&library_path) }.unwrap();
        let export = compiled
            .exports
            .iter()
            .find(|e| e.class == "PolyGsonTest" && e.name == "check")
            .expect("PolyGsonTest.check exported");
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        // SAFETY: `check()I` takes no arguments and returns one i32 word widened to i64.
        let entry: libloading::Symbol<'_, Entry> =
            unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
        let mut out: i64 = 0;
        // SAFETY: empty args slice, valid output slot.
        let status = unsafe { entry([].as_ptr(), &raw mut out) };
        assert_eq!(status, 0, "AOT status was {status}");
        assert_eq!(out, 1, "unexpected PolyGsonTest result: {out}");
    }

    /// DataFixerUpper's own classes compiled with a mod's: records, dispatch and combinators over
    /// JSON (`tests/fixtures/codecs`).
    #[test]
    fn compiles_datafixeruppers_codecs() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let library = root.join("src/aot/jdk/library/datafixerupper-8.0.16-serialization.jar");
        let directory = tempfile::tempdir().unwrap();
        let java = std::env::var_os("PUMPKIN_JAVA").map_or_else(|| "java".into(), std::path::PathBuf::from);
        let status = std::process::Command::new(java.with_file_name("javac"))
            .args(["--release", "25", "-implicit:none", "-proc:none", "-nowarn", "-d"])
            .arg(directory.path())
            .arg("-cp")
            .arg(&library)
            .arg("-sourcepath")
            .arg(root.join("src/aot/jdk"))
            .arg(root.join("tests/fixtures/codecs/CodecTest.java"))
            .status()
            .unwrap();
        assert!(status.success());
        let app = directory.path().join("app.jar");
        let mut archive = zip::ZipWriter::new(std::fs::File::create(&app).unwrap());
        for entry in std::fs::read_dir(directory.path()).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|extension| extension == "class") {
                archive
                    .start_file(path.file_name().unwrap().to_str().unwrap(), zip::write::SimpleFileOptions::default())
                    .unwrap();
                std::io::Write::write_all(&mut archive, &std::fs::read(&path).unwrap()).unwrap();
            }
        }
        archive.finish().unwrap();
        let compiled = super::compile_jars(&app, &[&library]).unwrap();
        let module = link(&compiled.object, directory.path());
        let export = compiled
            .exports
            .iter()
            .find(|export| export.class == "CodecTest" && export.name == "check")
            .expect("CodecTest.check");
        type Entry = unsafe extern "C" fn(*const i64, *mut i64) -> i32;
        // SAFETY: every export takes this ABI.
        let entry: libloading::Symbol<'_, Entry> = unsafe { module.get(export.symbol.as_bytes()) }.unwrap();
        let mut out = -1;
        // SAFETY: no arguments, one result slot.
        let status = unsafe { entry([].as_ptr(), &raw mut out) };
        // SAFETY: a traced module exports its last refusal's site as one `i64`.
        if let Ok(site) = unsafe { module.get::<*mut i64>(super::REFUSAL_SITE.as_bytes()) } {
            // SAFETY: as above.
            eprintln!("REFUSED SITE {}", unsafe { site.read_unaligned() });
        }
        assert_eq!((status, out), (0, 0), "estado y comprobación que falla");
    }
}
