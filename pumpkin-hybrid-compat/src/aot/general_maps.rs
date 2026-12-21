//! `java.util.HashMap` with the JDK's table, so iteration follows the same order: the spread
//! hash `h ^ (h >>> 16)`, a power-of-two table made at 16 (or `tableSizeFor` of the asked
//! capacity) on the first put, resizing at three quarters, bins split in order on resize and
//! new nodes at the end of their bin. A bin of 8 in a table under 64 resizes as the JDK does;
//! from 64 the JDK makes it a tree, which this map reports as `UNSUPPORTED`.
//!
//! `keySet`, `values` and `entrySet` are live views. Their iterators walk a snapshot list but
//! check the map's `modCount` as the JDK's do, and the entries are the map's own nodes.

use super::collections::{
    self, CONCURRENT_MODIFICATION, ELEMENTS, EXPECTED, LIST, LIST_BYTES, MAP, MAP_EXPECTED, MODS,
    SIZE, Via, slot,
};
use super::exceptions::UNSUPPORTED;
use super::{ARRAY_HEADER, Element, Emitter, FuncId, Kind, MemberRef, Plain, Value};
use crate::Result;
use cranelift_codegen::ir::{
    AbiParam, FuncRef, InstBuilder, MemFlagsData, UserFuncName, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use cranelift_module::Module;

pub(super) const HASH_MAP: &str = "java/util/HashMap";
pub(super) const NODE: &str = "java/util/HashMap$Node";
/// `keySet()` and `entrySet()`, told apart by their kind.
pub(super) const SET_VIEW: &str = "java/util/HashMap$KeySet";
pub(super) const VALUES_VIEW: &str = "java/util/HashMap$Values";
/// A set is a map whose keys are its elements, with the map's layout: it acts as the key
/// view of itself.
pub(super) const HASH_SET: &str = "java/util/HashSet";
/// The same map and set threading their nodes in insertion order, which iteration follows.
pub(super) const LINKED_HASH_MAP: &str = "java/util/LinkedHashMap";
pub(super) const LINKED_HASH_SET: &str = "java/util/LinkedHashSet";
/// A red-black tree in the map's layout: the root in the table's place, the comparator in the
/// threshold's and `TREE` as its mark. Its nodes are the hash map's, with the color in the
/// hash's place and the children and parent in the links'. The tree itself is the runtime's.
pub(super) const TREE_MAP: &str = "java/util/TreeMap";
pub(super) const CLASSES: [&str; 8] = [
    HASH_MAP,
    NODE,
    SET_VIEW,
    VALUES_VIEW,
    HASH_SET,
    LINKED_HASH_MAP,
    LINKED_HASH_SET,
    TREE_MAP,
];
pub(super) const INTERFACES: [&str; 5] = [
    "java/util/Map",
    "java/util/Set",
    "java/util/Map$Entry",
    "java/util/SortedMap",
    "java/util/NavigableMap",
];

/// A map: `[id, table, size, modCount, threshold]`. `MODS` matches the list's offset.
const TABLE: i32 = 8;
const THRESHOLD: i32 = 32;
/// A linked map's first and last node, and whether it is linked.
const HEAD: i32 = 40;
const TAIL: i32 = 48;
/// 0 for a hashed map, 1 in insertion order and 2 in access order.
const LINKED: i32 = 56;
/// The load factor's `float` bits; 0 is the default 0.75.
const LOAD: i32 = 64;
pub(super) const MAP_BYTES: i32 = 72;
const ACCESS_ORDER: i64 = 2;
/// The mark of a `TreeMap`, and where it keeps its comparator.
const TREE: i64 = 3;
const COMPARATOR: i32 = THRESHOLD;
const NO_SUCH_ELEMENT: i64 = 13;
const CLASS_CAST: i64 = 7;
/// A node: `[id, hash, key, value, next]`.
const HASH: i32 = 8;
pub(super) const KEY: i32 = 16;
pub(super) const VALUE: i32 = 24;
const NEXT: i32 = 32;
/// A linked map's neighbours in insertion order.
const BEFORE: i32 = 40;
const AFTER: i32 = 48;
pub(super) const NODE_BYTES: i32 = 56;
/// A view: `[id, map, kind]`.
const VIEW_MAP: i32 = 8;
const VIEW_KIND: i32 = 16;
pub(super) const VIEW_BYTES: i32 = 24;
pub(super) const KEYS: i64 = 0;
pub(super) const VALUES: i64 = 1;
pub(super) const ENTRIES: i64 = 2;
const DEFAULT_CAPACITY: i64 = 16;
const TREEIFY_THRESHOLD: i64 = 8;
const MIN_TREEIFY_CAPACITY: i64 = 64;
const MAXIMUM_CAPACITY: i64 = 1 << 30;
const ILLEGAL_ARGUMENT: i64 = 9;
/// `UnsupportedOperationException`.
pub(super) const UNSUPPORTED_OPERATION: i64 = 15;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MapCall {
    Init,
    InitCapacity,
    /// `(int, float)`: a capacity and a load factor.
    InitLoad,
    /// `LinkedHashMap(int, float, boolean accessOrder)`.
    InitAccess,
    Put,
    PutIfAbsent,
    Get,
    GetOrDefault,
    ContainsKey,
    ContainsValue,
    Remove,
    Size,
    IsEmpty,
    Clear,
    KeySet,
    Values,
    EntrySet,
    EntryKey,
    EntryValue,
    EntrySetValue,
    ViewIterator,
    ViewSize,
    ViewIsEmpty,
    ViewContains,
    SetAdd,
    SetRemove,
    ViewClear,
    ComputeIfAbsent,
    ComputeIfPresent,
    Compute,
    Merge,
    TreeInit,
    TreeInitComparator,
    FirstKey,
    LastKey,
    /// `ceilingKey`, `higherKey`, `floorKey` and `lowerKey`, by the runtime's mode.
    NearKey(i64),
}

impl MapCall {
    /// Arguments after the receiver, and the result.
    pub(super) const fn signature(self) -> (&'static [Kind], Kind) {
        use MapCall as M;
        match self {
            M::Init | M::Clear | M::ViewClear => (&[], Kind::Void),
            M::ComputeIfAbsent | M::ComputeIfPresent | M::Compute => {
                (&[Kind::Ref, Kind::Ref], Kind::Ref)
            }
            M::Merge => (&[Kind::Ref, Kind::Ref, Kind::Ref], Kind::Ref),
            M::TreeInit => (&[], Kind::Void),
            M::TreeInitComparator => (&[Kind::Ref], Kind::Void),
            M::FirstKey | M::LastKey => (&[], Kind::Ref),
            M::NearKey(_) => (&[Kind::Ref], Kind::Ref),
            M::InitCapacity => (&[Kind::Int], Kind::Void),
            M::InitLoad => (&[Kind::Int, Kind::Float], Kind::Void),
            M::InitAccess => (&[Kind::Int, Kind::Float, Kind::Int], Kind::Void),
            M::Put | M::PutIfAbsent | M::GetOrDefault => (&[Kind::Ref, Kind::Ref], Kind::Ref),
            M::Get | M::Remove | M::EntrySetValue => (&[Kind::Ref], Kind::Ref),
            M::ContainsKey | M::ContainsValue | M::ViewContains | M::SetAdd | M::SetRemove => {
                (&[Kind::Ref], Kind::Int)
            }
            M::Size | M::IsEmpty | M::ViewSize | M::ViewIsEmpty => (&[], Kind::Int),
            M::KeySet | M::Values | M::EntrySet | M::EntryKey | M::EntryValue | M::ViewIterator => {
                (&[], Kind::Ref)
            }
        }
    }

    /// Whether the call runs a function it is given.
    pub(super) const fn applies(self) -> bool {
        matches!(
            self,
            Self::ComputeIfAbsent | Self::ComputeIfPresent | Self::Compute | Self::Merge
        )
    }

    /// Whether the call hashes keys or compares them with `equals`.
    pub(super) const fn compares(self) -> bool {
        matches!(
            self,
            Self::Put
                | Self::PutIfAbsent
                | Self::Get
                | Self::GetOrDefault
                | Self::ContainsKey
                | Self::ContainsValue
                | Self::Remove
                | Self::ViewContains
                | Self::SetAdd
                | Self::SetRemove
                | Self::ComputeIfAbsent
                | Self::ComputeIfPresent
                | Self::Compute
                | Self::Merge
                | Self::NearKey(_)
        )
    }
}

pub(super) fn map_call(member: &MemberRef<'_>, via: Via, plain: &Plain) -> Option<MapCall> {
    use MapCall as M;
    let class = member.class_name.as_ref();
    let method = (
        member.name_and_type.name.as_ref(),
        member.name_and_type.descriptor.as_ref(),
    );
    let _ = plain;
    Some(match (via, class, method) {
        (
            Via::Special,
            HASH_MAP | HASH_SET | LINKED_HASH_MAP | LINKED_HASH_SET,
            ("<init>", "()V"),
        ) => M::Init,
        (
            Via::Special,
            HASH_MAP | HASH_SET | LINKED_HASH_MAP | LINKED_HASH_SET,
            ("<init>", "(I)V"),
        ) => M::InitCapacity,
        (
            Via::Special,
            HASH_MAP | HASH_SET | LINKED_HASH_MAP | LINKED_HASH_SET,
            ("<init>", "(IF)V"),
        ) => M::InitLoad,
        (Via::Special, LINKED_HASH_MAP, ("<init>", "(IFZ)V")) => M::InitAccess,
        (Via::Special, TREE_MAP, ("<init>", "()V")) => M::TreeInit,
        (Via::Special, TREE_MAP, ("<init>", "(Ljava/util/Comparator;)V")) => M::TreeInitComparator,
        (Via::Virtual, HASH_MAP | LINKED_HASH_MAP | TREE_MAP, method)
        | (
            Via::Interface,
            "java/util/Map" | "java/util/SortedMap" | "java/util/NavigableMap",
            method,
        ) => match method {
            ("firstKey", "()Ljava/lang/Object;") => M::FirstKey,
            ("lastKey", "()Ljava/lang/Object;") => M::LastKey,
            ("ceilingKey", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::NearKey(0),
            ("higherKey", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::NearKey(1),
            ("floorKey", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::NearKey(2),
            ("lowerKey", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::NearKey(3),
            ("put", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => M::Put,
            ("putIfAbsent", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                M::PutIfAbsent
            }
            (
                "computeIfAbsent",
                "(Ljava/lang/Object;Ljava/util/function/Function;)Ljava/lang/Object;",
            ) => M::ComputeIfAbsent,
            (
                "computeIfPresent",
                "(Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;",
            ) => M::ComputeIfPresent,
            (
                "compute",
                "(Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;",
            ) => M::Compute,
            (
                "merge",
                "(Ljava/lang/Object;Ljava/lang/Object;Ljava/util/function/BiFunction;)Ljava/lang/Object;",
            ) => M::Merge,
            ("get", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::Get,
            ("getOrDefault", "(Ljava/lang/Object;Ljava/lang/Object;)Ljava/lang/Object;") => {
                M::GetOrDefault
            }
            ("containsKey", "(Ljava/lang/Object;)Z") => M::ContainsKey,
            ("containsValue", "(Ljava/lang/Object;)Z") => M::ContainsValue,
            ("remove", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::Remove,
            ("size", "()I") => M::Size,
            ("isEmpty", "()Z") => M::IsEmpty,
            ("clear", "()V") => M::Clear,
            ("keySet", "()Ljava/util/Set;") => M::KeySet,
            ("values", "()Ljava/util/Collection;") => M::Values,
            ("entrySet", "()Ljava/util/Set;") => M::EntrySet,
            _ => return None,
        },
        (Via::Interface, "java/util/Map$Entry", method) => match method {
            ("getKey", "()Ljava/lang/Object;") => M::EntryKey,
            ("getValue", "()Ljava/lang/Object;") => M::EntryValue,
            ("setValue", "(Ljava/lang/Object;)Ljava/lang/Object;") => M::EntrySetValue,
            _ => return None,
        },
        (Via::Interface, "java/util/Set", method)
        | (Via::Virtual, HASH_SET | LINKED_HASH_SET, method) => match method {
            ("iterator", "()Ljava/util/Iterator;") => M::ViewIterator,
            ("size", "()I") => M::ViewSize,
            ("isEmpty", "()Z") => M::ViewIsEmpty,
            ("contains", "(Ljava/lang/Object;)Z") => M::ViewContains,
            ("add", "(Ljava/lang/Object;)Z") => M::SetAdd,
            ("remove", "(Ljava/lang/Object;)Z") => M::SetRemove,
            ("clear", "()V") => M::ViewClear,
            _ => return None,
        },
        _ => return None,
    })
}

/// The module functions of the maps.
pub(super) struct MapHelpers {
    spread: FuncId,
    find: FuncId,
    put: FuncId,
    remove: FuncId,
    clear: FuncId,
    snapshot: FuncId,
    access: FuncId,
    /// `computeIfAbsent`, `computeIfPresent`, `compute` and `merge`.
    compute: [FuncId; 4],
    /// A tree's `compare(map, a, b, status, arena)` and the runtime's first and near nodes.
    compare: FuncId,
    tree_first: FuncId,
    tree_near: FuncId,
    contains_value: FuncId,
    view_contains: FuncId,
}

/// Which of `HashMap`'s compute methods a function runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Compute {
    IfAbsent,
    IfPresent,
    Always,
    Merge,
}

/// `TreeMap.computeIfAbsent`, `computeIfPresent`, `compute` and `merge` as the JDK writes them,
/// over the tree's `getEntry`, `put` and `deleteEntry`: the function's run must leave `modCount`
/// alone, an entry with a null value counts as absent, and a null result removes the key.
fn emit_tree_compute(b: &mut FunctionBuilder<'_>, mode: Compute, params: &[Value], callees: &[FuncRef]) {
    let (map, key, value, function, status, arena) = (
        params[0], params[1], params[2], params[3], params[4], params[5],
    );
    let (find, put, remove, apply1, apply2) = (callees[0], callees[1], callees[2], callees[3], callees[4]);
    let zero = b.ins().iconst(types::I64, 0);
    let fail = |b: &mut FunctionBuilder<'_>, condition: Value, code: i64| {
        let refuse = b.create_block();
        let next = b.create_block();
        b.ins().brif(condition, refuse, &[], next, &[]);
        b.switch_to_block(refuse);
        let code = b.ins().iconst(types::I32, code);
        b.ins().store(MemFlagsData::new(), code, status, 0);
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().return_(&[zero]);
        b.switch_to_block(next);
    };
    let missing = b.ins().icmp_imm_s(IntCC::Equal, function, 0);
    fail(b, missing, 2);
    if mode == Compute::Merge {
        let missing = b.ins().icmp_imm_s(IntCC::Equal, value, 0);
        fail(b, missing, 2);
    }
    let found = b.ins().call(find, &[map, key, zero, status, arena]);
    let node = b.inst_results(found)[0];
    leave_if_thrown(b, status);
    let present = b.create_block();
    let absent = b.create_block();
    b.ins().brif(node, present, &[], absent, &[]);
    // The node's value, or 0 without one.
    b.switch_to_block(present);
    let old_present = load(b, node, VALUE);
    let joined = b.create_block();
    let old = b.append_block_param(joined, types::I64);
    b.ins().jump(joined, &[old_present.into()]);
    b.switch_to_block(absent);
    b.ins().jump(joined, &[zero.into()]);
    b.switch_to_block(joined);
    let has_value = b.ins().icmp_imm_s(IntCC::NotEqual, old, 0);
    // Stores `fresh` as the key's value: in its node, or a new one.
    let set = |b: &mut FunctionBuilder<'_>, fresh: Value| {
        let in_node = b.create_block();
        let insert = b.create_block();
        b.ins().brif(node, in_node, &[], insert, &[]);
        b.switch_to_block(in_node);
        store(b, fresh, node, VALUE);
        b.ins().return_(&[fresh]);
        b.switch_to_block(insert);
        b.ins().call(put, &[map, key, fresh, zero, status, arena]);
        leave_if_thrown(b, status);
        b.ins().return_(&[fresh]);
    };
    // Runs the function, then `ConcurrentModificationException` if it changed the map.
    let run = |b: &mut FunctionBuilder<'_>, call: FuncRef, arguments: &[Value]| {
        let before = load(b, map, MODS);
        let mut all = vec![function];
        all.extend_from_slice(arguments);
        all.extend([status, arena]);
        let found = b.ins().call(call, &all);
        let fresh = b.inst_results(found)[0];
        leave_if_thrown(b, status);
        let now = load(b, map, MODS);
        let changed = b.ins().icmp(IntCC::NotEqual, now, before);
        fail(b, changed, CONCURRENT_MODIFICATION);
        fresh
    };
    // A null result: the node goes, if there is one.
    let drop = |b: &mut FunctionBuilder<'_>| {
        let delete = b.create_block();
        let done = b.create_block();
        b.ins().brif(node, delete, &[], done, &[]);
        b.switch_to_block(delete);
        b.ins().call(remove, &[map, key, status, arena]);
        leave_if_thrown(b, status);
        b.ins().jump(done, &[]);
        b.switch_to_block(done);
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().return_(&[zero]);
    };
    let compute = b.create_block();
    let keep_old = b.create_block();
    match mode {
        Compute::IfAbsent => {
            b.ins().brif(has_value, keep_old, &[], compute, &[]);
            b.switch_to_block(keep_old);
            b.ins().return_(&[old]);
            b.switch_to_block(compute);
            let fresh = run(b, apply1, &[key]);
            let store_it = b.create_block();
            let none = b.create_block();
            b.ins().brif(fresh, store_it, &[], none, &[]);
            b.switch_to_block(none);
            b.ins().return_(&[zero]);
            b.switch_to_block(store_it);
            set(b, fresh);
        }
        Compute::IfPresent => {
            b.ins().brif(has_value, compute, &[], keep_old, &[]);
            b.switch_to_block(keep_old);
            b.ins().return_(&[zero]);
            b.switch_to_block(compute);
            let fresh = run(b, apply2, &[key, old]);
            let store_it = b.create_block();
            let none = b.create_block();
            b.ins().brif(fresh, store_it, &[], none, &[]);
            b.switch_to_block(none);
            drop(b);
            b.switch_to_block(store_it);
            set(b, fresh);
        }
        Compute::Always => {
            b.ins().jump(compute, &[]);
            b.switch_to_block(keep_old);
            b.ins().return_(&[old]);
            b.switch_to_block(compute);
            let fresh = run(b, apply2, &[key, old]);
            let store_it = b.create_block();
            let none = b.create_block();
            b.ins().brif(fresh, store_it, &[], none, &[]);
            b.switch_to_block(none);
            drop(b);
            b.switch_to_block(store_it);
            set(b, fresh);
        }
        Compute::Merge => {
            // An absent key, or one with a null value, takes the given value.
            b.ins().brif(has_value, compute, &[], keep_old, &[]);
            b.switch_to_block(keep_old);
            set(b, value);
            b.switch_to_block(compute);
            let fresh = run(b, apply2, &[old, value]);
            let store_it = b.create_block();
            let none = b.create_block();
            b.ins().brif(fresh, store_it, &[], none, &[]);
            b.switch_to_block(none);
            drop(b);
            b.switch_to_block(store_it);
            set(b, fresh);
        }
    }
}

/// `HashMap.computeIfAbsent`, `computeIfPresent`, `compute` and `merge` as the JDK writes them:
/// the table grows first when `size > threshold`, a new node goes at the head of its bin, the
/// function's run must leave `modCount` alone, and a null result removes the key.
#[expect(clippy::too_many_lines)]
fn emit_compute(
    b: &mut FunctionBuilder<'_>,
    mode: Compute,
    params: &[Value],
    callees: &[FuncRef],
    node_id: i64,
) {
    let (map, key, value, function, status, arena) = (
        params[0], params[1], params[2], params[3], params[4], params[5],
    );
    let (spread, same, resize, remove, access, find) = (
        callees[0], callees[1], callees[2], callees[3], callees[4], callees[5],
    );
    let (apply1, apply2) = (callees[6], callees[7]);
    let zero = b.ins().iconst(types::I64, 0);
    let fail = |b: &mut FunctionBuilder<'_>, condition: Value, code: i64| {
        let refuse = b.create_block();
        let next = b.create_block();
        b.ins().brif(condition, refuse, &[], next, &[]);
        b.switch_to_block(refuse);
        let code = b.ins().iconst(types::I32, code);
        b.ins().store(MemFlagsData::new(), code, status, 0);
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().return_(&[zero]);
        b.switch_to_block(next);
    };
    // A null function, or a null value for `merge`, is a `NullPointerException`.
    let missing = b.ins().icmp_imm_s(IntCC::Equal, function, 0);
    fail(b, missing, 2);
    if mode == Compute::Merge {
        let missing = b.ins().icmp_imm_s(IntCC::Equal, value, 0);
        fail(b, missing, 2);
    }
    let found = b.ins().call(spread, &[key, status, arena]);
    let hash = b.inst_results(found)[0];
    leave_if_thrown(b, status);
    let check_modified = |b: &mut FunctionBuilder<'_>, before: Value| {
        let now = load(b, map, MODS);
        let changed = b.ins().icmp(IntCC::NotEqual, now, before);
        fail(b, changed, CONCURRENT_MODIFICATION);
    };
    if mode == Compute::IfPresent {
        // `getNode(key)`: no growth, no insertion.
        let found = b.ins().call(find, &[map, key, hash, status, arena]);
        let node = b.inst_results(found)[0];
        leave_if_thrown(b, status);
        let present = b.create_block();
        let absent = b.create_block();
        b.ins().brif(node, present, &[], absent, &[]);
        b.switch_to_block(absent);
        b.ins().return_(&[zero]);
        b.switch_to_block(present);
        let old = load(b, node, VALUE);
        let has = b.create_block();
        b.ins().brif(old, has, &[], absent, &[]);
        b.switch_to_block(has);
        let before = load(b, map, MODS);
        let found = b.ins().call(apply2, &[function, key, old, status, arena]);
        let fresh = b.inst_results(found)[0];
        leave_if_thrown(b, status);
        check_modified(b, before);
        let keep = b.create_block();
        let drop = b.create_block();
        b.ins().brif(fresh, keep, &[], drop, &[]);
        b.switch_to_block(keep);
        store(b, fresh, node, VALUE);
        b.ins().call(access, &[map, node]);
        b.ins().return_(&[fresh]);
        b.switch_to_block(drop);
        b.ins().call(remove, &[map, key, status, arena]);
        leave_if_thrown(b, status);
        b.ins().return_(&[zero]);
        return;
    }
    // The table first: `size > threshold`, or none yet, grows it.
    let size = load(b, map, SIZE);
    let threshold = load(b, map, THRESHOLD);
    let over = b.ins().icmp(IntCC::SignedGreaterThan, size, threshold);
    let table = load(b, map, TABLE);
    let none = b.ins().icmp_imm_s(IntCC::Equal, table, 0);
    let grow = b.ins().bor(over, none);
    let growing = b.create_block();
    let ready = b.create_block();
    b.ins().brif(grow, growing, &[], ready, &[]);
    b.switch_to_block(growing);
    b.ins().call(resize, &[map, status, arena]);
    leave_if_thrown(b, status);
    b.ins().jump(ready, &[]);
    b.switch_to_block(ready);
    let table = load(b, map, TABLE);
    let n = capacity(b, table);
    let mask = b.ins().iadd_imm_s(n, -1);
    let index = b.ins().band(mask, hash);
    let at = slot(b, table, index);
    let first = load(b, at, 0);
    // The bin: the node of `key`, and how many came before it (or the whole bin).
    let walk = b.create_block();
    let node = b.append_block_param(walk, types::I64);
    let count = b.append_block_param(walk, types::I64);
    let located = b.create_block();
    let old = b.append_block_param(located, types::I64);
    let bin = b.append_block_param(located, types::I64);
    let check = b.create_block();
    b.ins().jump(walk, &[first.into(), zero.into()]);
    b.switch_to_block(walk);
    b.ins()
        .brif(node, check, &[], located, &[zero.into(), count.into()]);
    b.switch_to_block(check);
    let found = b.ins().call(same, &[node, key, hash, status, arena]);
    let matched = b.inst_results(found)[0];
    leave_if_thrown(b, status);
    let next = load(b, node, NEXT);
    let counted = b.ins().iadd_imm_s(count, 1);
    b.ins().brif(
        matched,
        located,
        &[node.into(), count.into()],
        walk,
        &[next.into(), counted.into()],
    );
    b.switch_to_block(located);
    let insert = |b: &mut FunctionBuilder<'_>, value: Value| {
        // `newNode(hash, key, value, first)` at the head; a linked map appends it to its order.
        let size = b.ins().iconst(types::I64, i64::from(NODE_BYTES));
        let node = super::allocate(b, arena, status, Kind::Long, size);
        let id = b.ins().iconst(types::I64, node_id);
        store(b, id, node, 0);
        store(b, hash, node, HASH);
        store(b, key, node, KEY);
        store(b, value, node, VALUE);
        store(b, first, node, NEXT);
        store(b, node, at, 0);
        let linked = load(b, map, LINKED);
        let append = b.create_block();
        let appended = b.create_block();
        b.ins().brif(linked, append, &[], appended, &[]);
        b.switch_to_block(append);
        let tail = load(b, map, TAIL);
        store(b, tail, node, BEFORE);
        store(b, node, map, TAIL);
        let head = b.create_block();
        let after = b.create_block();
        b.ins().brif(tail, after, &[], head, &[]);
        b.switch_to_block(head);
        store(b, node, map, HEAD);
        b.ins().jump(appended, &[]);
        b.switch_to_block(after);
        store(b, node, tail, AFTER);
        b.ins().jump(appended, &[]);
        b.switch_to_block(appended);
        // A full bin: under 64 positions the table grows, from 64 the JDK makes a tree.
        let crowded =
            b.ins()
                .icmp_imm_s(IntCC::SignedGreaterThanOrEqual, bin, TREEIFY_THRESHOLD - 1);
        let treeify = b.create_block();
        let settled = b.create_block();
        b.ins().brif(crowded, treeify, &[], settled, &[]);
        b.switch_to_block(treeify);
        let small = b
            .ins()
            .icmp_imm_s(IntCC::SignedLessThan, n, MIN_TREEIFY_CAPACITY);
        let tree = b.create_block();
        let grow = b.create_block();
        b.ins().brif(small, grow, &[], tree, &[]);
        b.switch_to_block(tree);
        let code = b.ins().iconst(types::I32, super::unsupported_code());
        b.ins().store(MemFlagsData::new(), code, status, 0);
        let zero = b.ins().iconst(types::I64, 0);
        b.ins().return_(&[zero]);
        b.switch_to_block(grow);
        b.ins().call(resize, &[map, status, arena]);
        leave_if_thrown(b, status);
        b.ins().jump(settled, &[]);
        b.switch_to_block(settled);
        let size = load(b, map, SIZE);
        let size = b.ins().iadd_imm_s(size, 1);
        store(b, size, map, SIZE);
    };
    let bump = |b: &mut FunctionBuilder<'_>, from: Value| {
        let mods = b.ins().iadd_imm_s(from, 1);
        store(b, mods, map, MODS);
    };
    match mode {
        Compute::IfAbsent => {
            let present = b.create_block();
            let compute = b.create_block();
            b.ins().brif(old, present, &[], compute, &[]);
            b.switch_to_block(present);
            let value = load(b, old, VALUE);
            let has = b.create_block();
            b.ins().brif(value, has, &[], compute, &[]);
            b.switch_to_block(has);
            b.ins().call(access, &[map, old]);
            b.ins().return_(&[value]);
            b.switch_to_block(compute);
            let before = load(b, map, MODS);
            let found = b.ins().call(apply1, &[function, key, status, arena]);
            let fresh = b.inst_results(found)[0];
            leave_if_thrown(b, status);
            check_modified(b, before);
            let nothing = b.create_block();
            let something = b.create_block();
            b.ins().brif(fresh, something, &[], nothing, &[]);
            b.switch_to_block(nothing);
            b.ins().return_(&[zero]);
            b.switch_to_block(something);
            let replace = b.create_block();
            let add = b.create_block();
            b.ins().brif(old, replace, &[], add, &[]);
            b.switch_to_block(replace);
            store(b, fresh, old, VALUE);
            b.ins().call(access, &[map, old]);
            b.ins().return_(&[fresh]);
            b.switch_to_block(add);
            insert(b, fresh);
            bump(b, before);
            b.ins().return_(&[fresh]);
        }
        Compute::Always => {
            let present = b.create_block();
            let joined = b.create_block();
            let current = b.append_block_param(joined, types::I64);
            b.ins().brif(old, present, &[], joined, &[zero.into()]);
            b.switch_to_block(present);
            let value = load(b, old, VALUE);
            b.ins().jump(joined, &[value.into()]);
            b.switch_to_block(joined);
            let before = load(b, map, MODS);
            let found = b
                .ins()
                .call(apply2, &[function, key, current, status, arena]);
            let fresh = b.inst_results(found)[0];
            leave_if_thrown(b, status);
            check_modified(b, before);
            let existing = b.create_block();
            let fresh_key = b.create_block();
            b.ins().brif(old, existing, &[], fresh_key, &[]);
            b.switch_to_block(existing);
            let keep = b.create_block();
            let drop = b.create_block();
            b.ins().brif(fresh, keep, &[], drop, &[]);
            b.switch_to_block(keep);
            store(b, fresh, old, VALUE);
            b.ins().call(access, &[map, old]);
            b.ins().return_(&[fresh]);
            b.switch_to_block(drop);
            b.ins().call(remove, &[map, key, status, arena]);
            leave_if_thrown(b, status);
            b.ins().return_(&[zero]);
            b.switch_to_block(fresh_key);
            let add = b.create_block();
            let nothing = b.create_block();
            b.ins().brif(fresh, add, &[], nothing, &[]);
            b.switch_to_block(nothing);
            b.ins().return_(&[zero]);
            b.switch_to_block(add);
            insert(b, fresh);
            bump(b, before);
            b.ins().return_(&[fresh]);
        }
        Compute::Merge => {
            let existing = b.create_block();
            let add = b.create_block();
            b.ins().brif(old, existing, &[], add, &[]);
            b.switch_to_block(add);
            let before = load(b, map, MODS);
            insert(b, value);
            bump(b, before);
            b.ins().return_(&[value]);
            b.switch_to_block(existing);
            let current = load(b, old, VALUE);
            let remap = b.create_block();
            let decided = b.create_block();
            let merged = b.append_block_param(decided, types::I64);
            b.ins().brif(current, remap, &[], decided, &[value.into()]);
            b.switch_to_block(remap);
            let before = load(b, map, MODS);
            let found = b
                .ins()
                .call(apply2, &[function, current, value, status, arena]);
            let fresh = b.inst_results(found)[0];
            leave_if_thrown(b, status);
            check_modified(b, before);
            b.ins().jump(decided, &[fresh.into()]);
            b.switch_to_block(decided);
            let keep = b.create_block();
            let drop = b.create_block();
            b.ins().brif(merged, keep, &[], drop, &[]);
            b.switch_to_block(keep);
            store(b, merged, old, VALUE);
            b.ins().call(access, &[map, old]);
            b.ins().return_(&[merged]);
            b.switch_to_block(drop);
            b.ins().call(remove, &[map, key, status, arena]);
            leave_if_thrown(b, status);
            b.ins().return_(&[zero]);
        }
        Compute::IfPresent => unreachable!("handled above"),
    }
}

/// Ids the map functions write into objects.
#[derive(Clone, Copy, Default)]
pub(super) struct MapIds {
    pub(super) node: i64,
    pub(super) list: i64,
    pub(super) iterator: i64,
    pub(super) set_view: i64,
    pub(super) values_view: i64,
    pub(super) hash_set: i64,
    pub(super) linked_map: i64,
    pub(super) linked_set: i64,
}

/// The map and the kind behind a view, or a set itself as its key view.
pub(super) fn parts(b: &mut FunctionBuilder<'_>, view: Value, sets: [i64; 2]) -> (Value, Value) {
    let class = load(b, view, 0);
    let hash = b.ins().icmp_imm_s(IntCC::Equal, class, sets[0]);
    let linked = b.ins().icmp_imm_s(IntCC::Equal, class, sets[1]);
    let is_set = b.ins().bor(hash, linked);
    let map = load(b, view, VIEW_MAP);
    let map = b.ins().select(is_set, view, map);
    let kind = load(b, view, VIEW_KIND);
    let keys = b.ins().iconst(types::I64, KEYS);
    (map, b.ins().select(is_set, keys, kind))
}

fn load(b: &mut FunctionBuilder<'_>, base: Value, offset: i32) -> Value {
    b.ins().load(types::I64, MemFlagsData::new(), base, offset)
}

fn store(b: &mut FunctionBuilder<'_>, value: Value, base: Value, offset: i32) {
    b.ins().store(MemFlagsData::new(), value, base, offset);
}

/// Returns 0 when a callee left the status set.
fn leave_if_thrown(b: &mut FunctionBuilder<'_>, status: Value) {
    let thrown = b.ins().load(types::I32, MemFlagsData::new(), status, 0);
    let leave = b.create_block();
    let next = b.create_block();
    b.ins().brif(thrown, leave, &[], next, &[]);
    b.switch_to_block(leave);
    let zero = b.ins().iconst(types::I64, 0);
    b.ins().return_(&[zero]);
    b.switch_to_block(next);
}

fn capacity(b: &mut FunctionBuilder<'_>, table: Value) -> Value {
    let length = b.ins().load(types::I32, MemFlagsData::new(), table, 0);
    b.ins().uextend(types::I64, length)
}

/// A zeroed `Object[]` of `length` in the arena.
fn new_array(b: &mut FunctionBuilder<'_>, length: Value, status: Value, arena: Value) -> Value {
    let bytes = b.ins().imul_imm_s(length, 8);
    let bytes = b.ins().iadd_imm_s(bytes, i64::from(ARRAY_HEADER));
    let array = super::allocate(b, arena, status, Kind::Long, bytes);
    let narrow = b.ins().ireduce(types::I32, length);
    b.ins().store(MemFlagsData::new(), narrow, array, 0);
    let tag = b.ins().iconst(types::I32, Element::Ref as i64 + 1);
    b.ins().store(MemFlagsData::new(), tag, array, 4);
    array
}

impl Emitter<'_> {
    /// A module function of pointer-sized arguments that calls `callees`.
    fn map_helper(
        &mut self,
        arguments: usize,
        result: types::Type,
        callees: &[FuncId],
        body: impl FnOnce(&mut FunctionBuilder<'_>, &[Value], &[FuncRef]),
    ) -> Result<FuncId> {
        let mut context = self.module.make_context();
        context
            .func
            .signature
            .params
            .extend((0..arguments).map(|_| AbiParam::new(types::I64)));
        context.func.signature.returns.push(AbiParam::new(result));
        let id = self
            .module
            .declare_anonymous_function(&context.func.signature)?;
        context.func.name = UserFuncName::user(0, id.as_u32());
        let callees: Vec<FuncRef> = callees
            .iter()
            .map(|callee| self.module.declare_func_in_func(*callee, &mut context.func))
            .collect();
        let config = self.module.target_config();
        let mut frontend = FunctionBuilderContext::new();
        let mut b = FunctionBuilder::new(&mut context.func, &mut frontend);
        let entry = b.create_block();
        b.append_block_params_for_function_params(entry);
        b.switch_to_block(entry);
        let params = b.block_params(entry).to_vec();
        body(&mut b, &params, &callees);
        b.seal_all_blocks();
        b.finalize(config);
        self.define(id, context)?;
        Ok(id)
    }

    #[expect(clippy::too_many_lines)]
    pub(super) fn map_helpers(
        &mut self,
        equals: FuncId,
        hash_code: FuncId,
        functions: [FuncId; 2],
        comparisons: [FuncId; 2],
        ids: MapIds,
    ) -> Result<MapHelpers> {
        let runtime =
            |emitter: &mut Self, name: &str, arguments: usize, returns: bool| -> Result<FuncId> {
                let mut signature = emitter.module.make_signature();
                signature
                    .params
                    .extend((0..arguments).map(|_| AbiParam::new(types::I64)));
                if returns {
                    signature.returns.push(AbiParam::new(types::I64));
                }
                Ok(emitter.module.declare_function(
                    name,
                    cranelift_module::Linkage::Import,
                    &signature,
                )?)
            };
        let tree_find = runtime(self, "pumpkin_tree_find", 5, true)?;
        let tree_put = runtime(self, "pumpkin_tree_put", 8, true)?;
        let tree_delete = runtime(self, "pumpkin_tree_delete", 2, false)?;
        let tree_first = runtime(self, "pumpkin_tree_first", 2, true)?;
        let tree_next = runtime(self, "pumpkin_tree_next", 1, true)?;
        let tree_near = runtime(self, "pumpkin_tree_near", 6, true)?;
        let compare_box = runtime(self, "pumpkin_compare_box", 3, true)?;
        let compare_string = runtime(self, "pumpkin_compare_string", 2, true)?;
        let compare = self.compare_helper(comparisons, [compare_box, compare_string])?;
        // `HashMap.hash(key)`: `h ^ (h >>> 16)`, and 0 for null.
        let spread = self.map_helper(3, types::I64, &[hash_code], |b, params, callees| {
            let (key, status, arena) = (params[0], params[1], params[2]);
            let present = b.create_block();
            let zero = b.ins().iconst(types::I64, 0);
            let null = b.create_block();
            b.ins().brif(key, present, &[], null, &[]);
            b.switch_to_block(null);
            b.ins().return_(&[zero]);
            b.switch_to_block(present);
            let found = b.ins().call(callees[0], &[key, status, arena]);
            let hash = b.inst_results(found)[0];
            leave_if_thrown(b, status);
            let high = b.ins().ushr_imm_s(hash, 16);
            let mixed = b.ins().bxor(hash, high);
            let wide = b.ins().sextend(types::I64, mixed);
            b.ins().return_(&[wide]);
        })?;
        // `node.hash == hash && (node.key == key || key != null && key.equals(node.key))`.
        let same = self.map_helper(5, types::I64, &[equals], |b, params, callees| {
            let (node, key, hash, status, arena) =
                (params[0], params[1], params[2], params[3], params[4]);
            let yes = b.create_block();
            let no = b.create_block();
            let keys = b.create_block();
            let compare = b.create_block();
            let own = load(b, node, HASH);
            let same_hash = b.ins().icmp(IntCC::Equal, own, hash);
            b.ins().brif(same_hash, keys, &[], no, &[]);
            b.switch_to_block(keys);
            let other = load(b, node, KEY);
            let same_key = b.ins().icmp(IntCC::Equal, other, key);
            let present = b.create_block();
            b.ins().brif(same_key, yes, &[], present, &[]);
            b.switch_to_block(present);
            b.ins().brif(key, compare, &[], no, &[]);
            b.switch_to_block(compare);
            let found = b.ins().call(callees[0], &[key, other, status, arena]);
            let equal = b.inst_results(found)[0];
            let equal = b.ins().uextend(types::I64, equal);
            b.ins().return_(&[equal]);
            b.switch_to_block(yes);
            let one = b.ins().iconst(types::I64, 1);
            b.ins().return_(&[one]);
            b.switch_to_block(no);
            let zero = b.ins().iconst(types::I64, 0);
            b.ins().return_(&[zero]);
        })?;
        // The node of `key` with its spread `hash`, or 0.
        let find = self.map_helper(5, types::I64, &[same], |b, params, callees| {
            let (map, key, hash, status, arena) =
                (params[0], params[1], params[2], params[3], params[4]);
            let zero = b.ins().iconst(types::I64, 0);
            let table = load(b, map, TABLE);
            let have = b.create_block();
            let none = b.create_block();
            b.ins().brif(table, have, &[], none, &[]);
            b.switch_to_block(have);
            let n = capacity(b, table);
            let mask = b.ins().iadd_imm_s(n, -1);
            let index = b.ins().band(mask, hash);
            let at = slot(b, table, index);
            let first = load(b, at, 0);
            let head = b.create_block();
            let node = b.append_block_param(head, types::I64);
            let check = b.create_block();
            let found = b.create_block();
            b.ins().jump(head, &[first.into()]);
            b.switch_to_block(head);
            b.ins().brif(node, check, &[], none, &[]);
            b.switch_to_block(check);
            let result = b.ins().call(callees[0], &[node, key, hash, status, arena]);
            let matched = b.inst_results(result)[0];
            leave_if_thrown(b, status);
            let next = load(b, node, NEXT);
            b.ins().brif(matched, found, &[], head, &[next.into()]);
            b.switch_to_block(found);
            b.ins().return_(&[node]);
            b.switch_to_block(none);
            b.ins().return_(&[zero]);
        })?;
        // A tree finds its node by comparing.
        let find = self.tree_or(5, find, &[tree_find, compare], |b, params, callees| {
            let (map, key, status, arena) = (params[0], params[1], params[3], params[4]);
            let compare = b.ins().func_addr(types::I64, callees[1]);
            let found = b
                .ins()
                .call(callees[0], &[map, key, compare, status, arena]);
            let node = b.inst_results(found)[0];
            b.ins().return_(&[node]);
        })?;
        // `HashMap.resize()`: the first table, or twice the capacity with each bin split in
        // order between its index and index + old capacity.
        let resize = self.map_helper(3, types::I64, &[], |b, params, _| {
            let (map, status, arena) = (params[0], params[1], params[2]);
            let old = load(b, map, TABLE);
            let measured = b.create_block();
            let old_capacity = b.append_block_param(measured, types::I64);
            let zero = b.ins().iconst(types::I64, 0);
            let present = b.create_block();
            b.ins().brif(old, present, &[], measured, &[zero.into()]);
            b.switch_to_block(present);
            let length = capacity(b, old);
            b.ins().jump(measured, &[length.into()]);
            b.switch_to_block(measured);
            let old_threshold = load(b, map, THRESHOLD);
            let had_table = b
                .ins()
                .icmp_imm_s(IntCC::SignedGreaterThan, old_capacity, 0);
            let had_threshold = b
                .ins()
                .icmp_imm_s(IntCC::SignedGreaterThan, old_threshold, 0);
            let doubled = b.ins().ishl_imm_s(old_capacity, 1);
            let large = b.ins().icmp_imm_s(
                IntCC::SignedGreaterThanOrEqual,
                old_capacity,
                DEFAULT_CAPACITY,
            );
            let twice = b.ins().ishl_imm_s(old_threshold, 1);
            let grown_threshold = b.ins().select(large, twice, zero);
            let default_capacity = b.ins().iconst(types::I64, DEFAULT_CAPACITY);
            let default_threshold = b.ins().iconst(types::I64, DEFAULT_CAPACITY * 3 / 4);
            let fresh_capacity = b
                .ins()
                .select(had_threshold, old_threshold, default_capacity);
            let fresh_threshold = b.ins().select(had_threshold, zero, default_threshold);
            let new_capacity = b.ins().select(had_table, doubled, fresh_capacity);
            let threshold = b.ins().select(had_table, grown_threshold, fresh_threshold);
            // `(int) (capacity * loadFactor)` in `float`, or `Integer.MAX_VALUE` from 2^30.
            let bits = b.ins().load(types::I32, MemFlagsData::new(), map, LOAD);
            let default = b.ins().iconst(types::I32, i64::from(0.75_f32.to_bits()));
            let bits = b.ins().select(bits, bits, default);
            let factor = b.ins().bitcast(types::F32, MemFlagsData::new(), bits);
            let wide = b.ins().fcvt_from_sint(types::F32, new_capacity);
            let product = b.ins().fmul(wide, factor);
            let limit = b
                .ins()
                .f32const(cranelift_codegen::ir::immediates::Ieee32::with_float(
                    MAXIMUM_CAPACITY as f32,
                ));
            let fits = b.ins().fcmp(
                cranelift_codegen::ir::condcodes::FloatCC::LessThan,
                product,
                limit,
            );
            let small = b
                .ins()
                .icmp_imm_s(IntCC::SignedLessThan, new_capacity, MAXIMUM_CAPACITY);
            let fits = b.ins().band(fits, small);
            let truncated = b.ins().fcvt_to_sint_sat(types::I64, product);
            let largest = b.ins().iconst(types::I64, i64::from(i32::MAX));
            let computed = b.ins().select(fits, truncated, largest);
            let unset = b.ins().icmp_imm_s(IntCC::Equal, threshold, 0);
            let threshold = b.ins().select(unset, computed, threshold);
            store(b, threshold, map, THRESHOLD);
            let table = new_array(b, new_capacity, status, arena);
            store(b, table, map, TABLE);
            let split = b.create_block();
            let done = b.create_block();
            b.ins().brif(old, split, &[], done, &[]);
            b.switch_to_block(split);
            let bins = b.create_block();
            let j = b.append_block_param(bins, types::I64);
            let bin = b.create_block();
            b.ins().jump(bins, &[zero.into()]);
            b.switch_to_block(bins);
            let more = b.ins().icmp(IntCC::SignedLessThan, j, old_capacity);
            b.ins().brif(more, bin, &[], done, &[]);
            b.switch_to_block(bin);
            let at = slot(b, old, j);
            let first = load(b, at, 0);
            let walk = b.create_block();
            let lo_head = b.append_block_param(walk, types::I64);
            let lo_tail = b.append_block_param(walk, types::I64);
            let hi_head = b.append_block_param(walk, types::I64);
            let hi_tail = b.append_block_param(walk, types::I64);
            let node = b.append_block_param(walk, types::I64);
            let step = b.create_block();
            let place = b.create_block();
            b.ins().jump(
                walk,
                &[
                    zero.into(),
                    zero.into(),
                    zero.into(),
                    zero.into(),
                    first.into(),
                ],
            );
            b.switch_to_block(walk);
            b.ins().brif(node, step, &[], place, &[]);
            b.switch_to_block(step);
            let next = load(b, node, NEXT);
            let hash = load(b, node, HASH);
            let bit = b.ins().band(hash, old_capacity);
            let high = b.ins().icmp_imm_s(IntCC::NotEqual, bit, 0);
            // Appends `node` to the lo or hi list, keeping the bin's order.
            let to_high = b.create_block();
            let to_low = b.create_block();
            b.ins().brif(high, to_high, &[], to_low, &[]);
            for (block, is_high) in [(to_low, false), (to_high, true)] {
                b.switch_to_block(block);
                let (head, tail) = if is_high {
                    (hi_head, hi_tail)
                } else {
                    (lo_head, lo_tail)
                };
                let link = b.create_block();
                let linked = b.create_block();
                let new_head = b.append_block_param(linked, types::I64);
                b.ins().brif(tail, link, &[], linked, &[node.into()]);
                b.switch_to_block(link);
                store(b, node, tail, NEXT);
                b.ins().jump(linked, &[head.into()]);
                b.switch_to_block(linked);
                let args: [cranelift_codegen::ir::BlockArg; 5] = if is_high {
                    [
                        lo_head.into(),
                        lo_tail.into(),
                        new_head.into(),
                        node.into(),
                        next.into(),
                    ]
                } else {
                    [
                        new_head.into(),
                        node.into(),
                        hi_head.into(),
                        hi_tail.into(),
                        next.into(),
                    ]
                };
                b.ins().jump(walk, &args);
            }
            b.switch_to_block(place);
            for (head, tail, offset) in [(lo_head, lo_tail, 0), (hi_head, hi_tail, 1)] {
                let end = b.create_block();
                let after = b.create_block();
                b.ins().brif(tail, end, &[], after, &[]);
                b.switch_to_block(end);
                store(b, zero, tail, NEXT);
                let index = if offset == 0 {
                    j
                } else {
                    b.ins().iadd(j, old_capacity)
                };
                let at = slot(b, table, index);
                store(b, head, at, 0);
                b.ins().jump(after, &[]);
                b.switch_to_block(after);
            }
            let following = b.ins().iadd_imm_s(j, 1);
            b.ins().jump(bins, &[following.into()]);
            b.switch_to_block(done);
            b.ins().return_(&[zero]);
        })?;
        let node_id = ids.node;
        // `LinkedHashMap.afterNodeAccess`: in access order, a used node moves to the end and
        // counts as a modification, unless it is already last.
        let access = self.map_helper(2, types::I64, &[], |b, params, _| {
            let (map, node) = (params[0], params[1]);
            let zero = b.ins().iconst(types::I64, 0);
            let done = b.create_block();
            let check = b.create_block();
            let linked = load(b, map, LINKED);
            let ordered = b.ins().icmp_imm_s(IntCC::Equal, linked, ACCESS_ORDER);
            b.ins().brif(ordered, check, &[], done, &[]);
            b.switch_to_block(check);
            let last = load(b, map, TAIL);
            let already = b.ins().icmp(IntCC::Equal, last, node);
            let mov = b.create_block();
            b.ins().brif(already, done, &[], mov, &[]);
            b.switch_to_block(mov);
            let before = load(b, node, BEFORE);
            let after = load(b, node, AFTER);
            store(b, zero, node, AFTER);
            for (neighbour, end, link, other) in
                [(before, HEAD, AFTER, after), (after, TAIL, BEFORE, before)]
            {
                let inner = b.create_block();
                let edge = b.create_block();
                let next = b.create_block();
                b.ins().brif(neighbour, inner, &[], edge, &[]);
                b.switch_to_block(inner);
                store(b, other, neighbour, link);
                b.ins().jump(next, &[]);
                b.switch_to_block(edge);
                store(b, other, map, end);
                b.ins().jump(next, &[]);
                b.switch_to_block(next);
            }
            let last = load(b, map, TAIL);
            let empty = b.create_block();
            let append = b.create_block();
            let appended = b.create_block();
            b.ins().brif(last, append, &[], empty, &[]);
            b.switch_to_block(empty);
            store(b, node, map, HEAD);
            b.ins().jump(appended, &[]);
            b.switch_to_block(append);
            store(b, last, node, BEFORE);
            store(b, node, last, AFTER);
            b.ins().jump(appended, &[]);
            b.switch_to_block(appended);
            store(b, node, map, TAIL);
            let mods = load(b, map, MODS);
            let mods = b.ins().iadd_imm_s(mods, 1);
            store(b, mods, map, MODS);
            b.ins().jump(done, &[]);
            b.switch_to_block(done);
            b.ins().return_(&[zero]);
        })?;
        // `HashMap.putVal`: the old value of an equal key, or null after inserting.
        // `only` is `putVal`'s `onlyIfAbsent`: an existing non-null value stays.
        let put = self.map_helper(
            6,
            types::I64,
            &[spread, same, resize, access],
            |b, params, callees| {
                let (map, key, value, only, status, arena) = (
                    params[0], params[1], params[2], params[3], params[4], params[5],
                );
                let (spread, same, resize, access) =
                    (callees[0], callees[1], callees[2], callees[3]);
                let zero = b.ins().iconst(types::I64, 0);
                let found = b.ins().call(spread, &[key, status, arena]);
                let hash = b.inst_results(found)[0];
                leave_if_thrown(b, status);
                let table = load(b, map, TABLE);
                let make = b.create_block();
                let ready = b.create_block();
                b.ins().brif(table, ready, &[], make, &[]);
                b.switch_to_block(make);
                b.ins().call(resize, &[map, status, arena]);
                leave_if_thrown(b, status);
                b.ins().jump(ready, &[]);
                b.switch_to_block(ready);
                let table = load(b, map, TABLE);
                let n = capacity(b, table);
                let mask = b.ins().iadd_imm_s(n, -1);
                let index = b.ins().band(mask, hash);
                let at = slot(b, table, index);
                let first = load(b, at, 0);
                let new_node = |b: &mut FunctionBuilder<'_>| {
                    let size = b.ins().iconst(types::I64, i64::from(NODE_BYTES));
                    let node = super::allocate(b, arena, status, Kind::Long, size);
                    let id = b.ins().iconst(types::I64, node_id);
                    store(b, id, node, 0);
                    store(b, hash, node, HASH);
                    store(b, key, node, KEY);
                    store(b, value, node, VALUE);
                    // A linked map appends the node to its insertion order.
                    let linked = load(b, map, LINKED);
                    let append = b.create_block();
                    let appended = b.create_block();
                    b.ins().brif(linked, append, &[], appended, &[]);
                    b.switch_to_block(append);
                    let tail = load(b, map, TAIL);
                    store(b, tail, node, BEFORE);
                    store(b, node, map, TAIL);
                    let first = b.create_block();
                    let after = b.create_block();
                    b.ins().brif(tail, after, &[], first, &[]);
                    b.switch_to_block(first);
                    store(b, node, map, HEAD);
                    b.ins().jump(appended, &[]);
                    b.switch_to_block(after);
                    store(b, node, tail, AFTER);
                    b.ins().jump(appended, &[]);
                    b.switch_to_block(appended);
                    node
                };
                let inserted = b.create_block();
                let existing = b.create_block();
                let found_node = b.append_block_param(existing, types::I64);
                let empty = b.create_block();
                let occupied = b.create_block();
                b.ins().brif(first, occupied, &[], empty, &[]);
                b.switch_to_block(empty);
                let node = new_node(b);
                store(b, node, at, 0);
                b.ins().jump(inserted, &[]);
                b.switch_to_block(occupied);
                let result = b.ins().call(same, &[first, key, hash, status, arena]);
                let matched = b.inst_results(result)[0];
                leave_if_thrown(b, status);
                let walk = b.create_block();
                let previous = b.append_block_param(walk, types::I64);
                let count = b.append_block_param(walk, types::I64);
                b.ins().brif(
                    matched,
                    existing,
                    &[first.into()],
                    walk,
                    &[first.into(), zero.into()],
                );
                b.switch_to_block(walk);
                let next = load(b, previous, NEXT);
                let append = b.create_block();
                let compare = b.create_block();
                b.ins().brif(next, compare, &[], append, &[]);
                b.switch_to_block(append);
                let node = new_node(b);
                store(b, node, previous, NEXT);
                // A bin of `TREEIFY_THRESHOLD` nodes: `treeifyBin`.
                let crowded = b.ins().icmp_imm_s(
                    IntCC::SignedGreaterThanOrEqual,
                    count,
                    TREEIFY_THRESHOLD - 1,
                );
                let treeify = b.create_block();
                b.ins().brif(crowded, treeify, &[], inserted, &[]);
                b.switch_to_block(treeify);
                let small = b
                    .ins()
                    .icmp_imm_s(IntCC::SignedLessThan, n, MIN_TREEIFY_CAPACITY);
                let grow = b.create_block();
                let tree = b.create_block();
                b.ins().brif(small, grow, &[], tree, &[]);
                b.switch_to_block(grow);
                b.ins().call(resize, &[map, status, arena]);
                leave_if_thrown(b, status);
                b.ins().jump(inserted, &[]);
                b.switch_to_block(tree);
                let code = b.ins().iconst(types::I32, super::unsupported_code());
                b.ins().store(MemFlagsData::new(), code, status, 0);
                b.ins().return_(&[zero]);
                b.switch_to_block(compare);
                let result = b.ins().call(same, &[next, key, hash, status, arena]);
                let matched = b.inst_results(result)[0];
                leave_if_thrown(b, status);
                let counted = b.ins().iadd_imm_s(count, 1);
                b.ins().brif(
                    matched,
                    existing,
                    &[next.into()],
                    walk,
                    &[next.into(), counted.into()],
                );
                b.switch_to_block(existing);
                let old = load(b, found_node, VALUE);
                let present = b.ins().icmp_imm_s(IntCC::NotEqual, old, 0);
                let asked = b.ins().icmp_imm_s(IntCC::NotEqual, only, 0);
                let keep = b.ins().band(present, asked);
                let stored = b.ins().select(keep, old, value);
                store(b, stored, found_node, VALUE);
                b.ins().call(access, &[map, found_node]);
                b.ins().return_(&[old]);
                b.switch_to_block(inserted);
                let mods = load(b, map, MODS);
                let mods = b.ins().iadd_imm_s(mods, 1);
                store(b, mods, map, MODS);
                let size = load(b, map, SIZE);
                let size = b.ins().iadd_imm_s(size, 1);
                store(b, size, map, SIZE);
                let threshold = load(b, map, THRESHOLD);
                let over = b.ins().icmp(IntCC::SignedGreaterThan, size, threshold);
                let grow = b.create_block();
                let done = b.create_block();
                b.ins().brif(over, grow, &[], done, &[]);
                b.switch_to_block(grow);
                b.ins().call(resize, &[map, status, arena]);
                leave_if_thrown(b, status);
                b.ins().jump(done, &[]);
                b.switch_to_block(done);
                b.ins().return_(&[zero]);
            },
        )?;
        let node_bytes = i64::from(NODE_BYTES);
        let put = self.tree_or(6, put, &[tree_put, compare], |b, params, callees| {
            let (map, key, value, only, status, arena) = (
                params[0], params[1], params[2], params[3], params[4], params[5],
            );
            let compare = b.ins().func_addr(types::I64, callees[1]);
            let id = b.ins().iconst(types::I64, node_id);
            let found = b.ins().call(
                callees[0],
                &[map, key, value, only, compare, id, status, arena],
            );
            let old = b.inst_results(found)[0];
            b.ins().return_(&[old]);
        })?;
        // `HashMap.removeNode`: unlinks the node of `key` and returns it, or 0.
        let remove = self.map_helper(4, types::I64, &[spread, same], |b, params, callees| {
            let (map, key, status, arena) = (params[0], params[1], params[2], params[3]);
            let zero = b.ins().iconst(types::I64, 0);
            let found = b.ins().call(callees[0], &[key, status, arena]);
            let hash = b.inst_results(found)[0];
            leave_if_thrown(b, status);
            let table = load(b, map, TABLE);
            let have = b.create_block();
            let none = b.create_block();
            b.ins().brif(table, have, &[], none, &[]);
            b.switch_to_block(have);
            let n = capacity(b, table);
            let mask = b.ins().iadd_imm_s(n, -1);
            let index = b.ins().band(mask, hash);
            let at = slot(b, table, index);
            let first = load(b, at, 0);
            let walk = b.create_block();
            let previous = b.append_block_param(walk, types::I64);
            let node = b.append_block_param(walk, types::I64);
            let check = b.create_block();
            let unlink = b.create_block();
            b.ins().jump(walk, &[zero.into(), first.into()]);
            b.switch_to_block(walk);
            b.ins().brif(node, check, &[], none, &[]);
            b.switch_to_block(check);
            let result = b.ins().call(callees[1], &[node, key, hash, status, arena]);
            let matched = b.inst_results(result)[0];
            leave_if_thrown(b, status);
            let next = load(b, node, NEXT);
            b.ins()
                .brif(matched, unlink, &[], walk, &[node.into(), next.into()]);
            b.switch_to_block(unlink);
            let head = b.create_block();
            let middle = b.create_block();
            let unlinked = b.create_block();
            b.ins().brif(previous, middle, &[], head, &[]);
            b.switch_to_block(head);
            store(b, next, at, 0);
            b.ins().jump(unlinked, &[]);
            b.switch_to_block(middle);
            store(b, next, previous, NEXT);
            b.ins().jump(unlinked, &[]);
            b.switch_to_block(unlinked);
            // A linked map also takes the node out of its insertion order.
            let linked = load(b, map, LINKED);
            let detach = b.create_block();
            let detached = b.create_block();
            b.ins().brif(linked, detach, &[], detached, &[]);
            b.switch_to_block(detach);
            let before = load(b, node, BEFORE);
            let after = load(b, node, AFTER);
            for (neighbour, end, link, other) in
                [(before, HEAD, AFTER, after), (after, TAIL, BEFORE, before)]
            {
                let inner = b.create_block();
                let edge = b.create_block();
                let done = b.create_block();
                b.ins().brif(neighbour, inner, &[], edge, &[]);
                b.switch_to_block(inner);
                store(b, other, neighbour, link);
                b.ins().jump(done, &[]);
                b.switch_to_block(edge);
                store(b, other, map, end);
                b.ins().jump(done, &[]);
                b.switch_to_block(done);
            }
            b.ins().jump(detached, &[]);
            b.switch_to_block(detached);
            let mods = load(b, map, MODS);
            let mods = b.ins().iadd_imm_s(mods, 1);
            store(b, mods, map, MODS);
            let size = load(b, map, SIZE);
            let size = b.ins().iadd_imm_s(size, -1);
            store(b, size, map, SIZE);
            b.ins().return_(&[node]);
            b.switch_to_block(none);
            b.ins().return_(&[zero]);
        })?;
        // `TreeMap.remove`: `deleteEntry` may move the successor's key and value into the
        // found node, so the caller gets a copy of the removed entry.
        let remove = self.tree_or(
            4,
            remove,
            &[tree_find, tree_delete, compare],
            |b, params, callees| {
                let (map, key, status, arena) = (params[0], params[1], params[2], params[3]);
                let compare = b.ins().func_addr(types::I64, callees[2]);
                let found = b
                    .ins()
                    .call(callees[0], &[map, key, compare, status, arena]);
                let node = b.inst_results(found)[0];
                leave_if_thrown(b, status);
                let present = b.create_block();
                let absent = b.create_block();
                b.ins().brif(node, present, &[], absent, &[]);
                b.switch_to_block(absent);
                let zero = b.ins().iconst(types::I64, 0);
                b.ins().return_(&[zero]);
                b.switch_to_block(present);
                let size = b.ins().iconst(types::I64, node_bytes);
                let copy = super::allocate(b, arena, status, Kind::Long, size);
                let id = b.ins().iconst(types::I64, node_id);
                store(b, id, copy, 0);
                for offset in [KEY, VALUE] {
                    let field = load(b, node, offset);
                    store(b, field, copy, offset);
                }
                b.ins().call(callees[1], &[map, node]);
                b.ins().return_(&[copy]);
            },
        )?;
        // `HashMap.clear()`: the table keeps its capacity, so later order is the JDK's.
        let clear = self.map_helper(1, types::I64, &[], |b, params, _| {
            let map = params[0];
            let zero = b.ins().iconst(types::I64, 0);
            let mods = load(b, map, MODS);
            let mods = b.ins().iadd_imm_s(mods, 1);
            store(b, mods, map, MODS);
            store(b, zero, map, HEAD);
            store(b, zero, map, TAIL);
            let table = load(b, map, TABLE);
            let size = load(b, map, SIZE);
            let filled = b.ins().icmp_imm_s(IntCC::SignedGreaterThan, size, 0);
            let present = b.ins().icmp_imm_s(IntCC::NotEqual, table, 0);
            let wipe = b.ins().band(filled, present);
            let start = b.create_block();
            let done = b.create_block();
            b.ins().brif(wipe, start, &[], done, &[]);
            b.switch_to_block(start);
            store(b, zero, map, SIZE);
            let n = capacity(b, table);
            let head = b.create_block();
            let i = b.append_block_param(head, types::I64);
            let body = b.create_block();
            b.ins().jump(head, &[zero.into()]);
            b.switch_to_block(head);
            let more = b.ins().icmp(IntCC::SignedLessThan, i, n);
            b.ins().brif(more, body, &[], done, &[]);
            b.switch_to_block(body);
            let at = slot(b, table, i);
            store(b, zero, at, 0);
            let next = b.ins().iadd_imm_s(i, 1);
            b.ins().jump(head, &[next.into()]);
            b.switch_to_block(done);
            b.ins().return_(&[zero]);
        })?;
        let clear = self.tree_or(1, clear, &[], |b, params, _| {
            let map = params[0];
            let zero = b.ins().iconst(types::I64, 0);
            let mods = load(b, map, MODS);
            let mods = b.ins().iadd_imm_s(mods, 1);
            store(b, mods, map, MODS);
            store(b, zero, map, SIZE);
            store(b, zero, map, TABLE);
            b.ins().return_(&[zero]);
        })?;
        // The keys, values or nodes in table order, as a new list.
        let list_id = ids.list;
        let snapshot = self.map_helper(4, types::I64, &[], |b, params, _| {
            let (map, kind, status, arena) = (params[0], params[1], params[2], params[3]);
            let zero = b.ins().iconst(types::I64, 0);
            let size = load(b, map, SIZE);
            let elements = new_array(b, size, status, arena);
            let bytes = b.ins().iconst(types::I64, i64::from(LIST_BYTES));
            let list = super::allocate(b, arena, status, Kind::Long, bytes);
            let id = b.ins().iconst(types::I64, list_id);
            store(b, id, list, 0);
            store(b, elements, list, ELEMENTS);
            store(b, size, list, SIZE);
            let pick = |b: &mut FunctionBuilder<'_>, node: Value| {
                let key = load(b, node, KEY);
                let value = load(b, node, VALUE);
                let is_key = b.ins().icmp_imm_s(IntCC::Equal, kind, KEYS);
                let is_value = b.ins().icmp_imm_s(IntCC::Equal, kind, VALUES);
                let element = b.ins().select(is_value, value, node);
                b.ins().select(is_key, key, element)
            };
            // A linked map walks its insertion order instead of its table.
            let linked = load(b, map, LINKED);
            let ordered = b.create_block();
            let tabled = b.create_block();
            b.ins().brif(linked, ordered, &[], tabled, &[]);
            b.switch_to_block(ordered);
            let walk = b.create_block();
            let node = b.append_block_param(walk, types::I64);
            let index = b.append_block_param(walk, types::I64);
            let take = b.create_block();
            let finished = b.create_block();
            let head = load(b, map, HEAD);
            b.ins().jump(walk, &[head.into(), zero.into()]);
            b.switch_to_block(walk);
            b.ins().brif(node, take, &[], finished, &[]);
            b.switch_to_block(take);
            let element = pick(b, node);
            let to = slot(b, elements, index);
            store(b, element, to, 0);
            let next = load(b, node, AFTER);
            let following = b.ins().iadd_imm_s(index, 1);
            b.ins().jump(walk, &[next.into(), following.into()]);
            b.switch_to_block(finished);
            b.ins().return_(&[list]);
            b.switch_to_block(tabled);
            let table = load(b, map, TABLE);
            let have = b.create_block();
            let done = b.create_block();
            b.ins().brif(table, have, &[], done, &[]);
            b.switch_to_block(have);
            let n = capacity(b, table);
            let bins = b.create_block();
            let j = b.append_block_param(bins, types::I64);
            let k = b.append_block_param(bins, types::I64);
            let bin = b.create_block();
            b.ins().jump(bins, &[zero.into(), zero.into()]);
            b.switch_to_block(bins);
            let more = b.ins().icmp(IntCC::SignedLessThan, j, n);
            b.ins().brif(more, bin, &[], done, &[]);
            b.switch_to_block(bin);
            let at = slot(b, table, j);
            let first = load(b, at, 0);
            let walk = b.create_block();
            let node = b.append_block_param(walk, types::I64);
            let index = b.append_block_param(walk, types::I64);
            let take = b.create_block();
            let next_bin = b.create_block();
            let taken = b.append_block_param(next_bin, types::I64);
            b.ins().jump(walk, &[first.into(), k.into()]);
            b.switch_to_block(walk);
            b.ins().brif(node, take, &[], next_bin, &[index.into()]);
            b.switch_to_block(take);
            let key = load(b, node, KEY);
            let value = load(b, node, VALUE);
            let is_key = b.ins().icmp_imm_s(IntCC::Equal, kind, KEYS);
            let is_value = b.ins().icmp_imm_s(IntCC::Equal, kind, VALUES);
            let element = b.ins().select(is_value, value, node);
            let element = b.ins().select(is_key, key, element);
            let to = slot(b, elements, index);
            store(b, element, to, 0);
            let next = load(b, node, NEXT);
            let following = b.ins().iadd_imm_s(index, 1);
            b.ins().jump(walk, &[next.into(), following.into()]);
            b.switch_to_block(next_bin);
            let next_j = b.ins().iadd_imm_s(j, 1);
            b.ins().jump(bins, &[next_j.into(), taken.into()]);
            b.switch_to_block(done);
            b.ins().return_(&[list]);
        })?;
        // A tree's snapshot is in key order.
        let snapshot = self.tree_or(
            4,
            snapshot,
            &[tree_first, tree_next],
            |b, params, callees| {
                let (map, kind, status, arena) = (params[0], params[1], params[2], params[3]);
                let zero = b.ins().iconst(types::I64, 0);
                let size = load(b, map, SIZE);
                let elements = new_array(b, size, status, arena);
                let bytes = b.ins().iconst(types::I64, i64::from(LIST_BYTES));
                let list = super::allocate(b, arena, status, Kind::Long, bytes);
                let id = b.ins().iconst(types::I64, list_id);
                store(b, id, list, 0);
                store(b, elements, list, ELEMENTS);
                store(b, size, list, SIZE);
                let found = b.ins().call(callees[0], &[map, zero]);
                let first = b.inst_results(found)[0];
                let walk = b.create_block();
                let node = b.append_block_param(walk, types::I64);
                let index = b.append_block_param(walk, types::I64);
                let take = b.create_block();
                let finished = b.create_block();
                b.ins().jump(walk, &[first.into(), zero.into()]);
                b.switch_to_block(walk);
                b.ins().brif(node, take, &[], finished, &[]);
                b.switch_to_block(take);
                let key = load(b, node, KEY);
                let value = load(b, node, VALUE);
                let is_key = b.ins().icmp_imm_s(IntCC::Equal, kind, KEYS);
                let is_value = b.ins().icmp_imm_s(IntCC::Equal, kind, VALUES);
                let element = b.ins().select(is_value, value, node);
                let element = b.ins().select(is_key, key, element);
                let to = slot(b, elements, index);
                store(b, element, to, 0);
                let found = b.ins().call(callees[1], &[node]);
                let next = b.inst_results(found)[0];
                let following = b.ins().iadd_imm_s(index, 1);
                b.ins().jump(walk, &[next.into(), following.into()]);
                b.switch_to_block(finished);
                b.ins().return_(&[list]);
            },
        )?;
        // `containsValue`: `v == value || value != null && value.equals(v)`.
        let contains_value = self.map_helper(4, types::I64, &[equals], |b, params, callees| {
            let (map, wanted, status, arena) = (params[0], params[1], params[2], params[3]);
            let zero = b.ins().iconst(types::I64, 0);
            let one = b.ins().iconst(types::I64, 1);
            let table = load(b, map, TABLE);
            let have = b.create_block();
            let none = b.create_block();
            let yes = b.create_block();
            b.ins().brif(table, have, &[], none, &[]);
            b.switch_to_block(have);
            let n = capacity(b, table);
            let bins = b.create_block();
            let j = b.append_block_param(bins, types::I64);
            let bin = b.create_block();
            b.ins().jump(bins, &[zero.into()]);
            b.switch_to_block(bins);
            let more = b.ins().icmp(IntCC::SignedLessThan, j, n);
            b.ins().brif(more, bin, &[], none, &[]);
            b.switch_to_block(bin);
            let at = slot(b, table, j);
            let first = load(b, at, 0);
            let walk = b.create_block();
            let node = b.append_block_param(walk, types::I64);
            let check = b.create_block();
            let compare = b.create_block();
            let next_node = b.create_block();
            let next_bin = b.create_block();
            b.ins().jump(walk, &[first.into()]);
            b.switch_to_block(walk);
            b.ins().brif(node, check, &[], next_bin, &[]);
            b.switch_to_block(check);
            let value = load(b, node, VALUE);
            let same = b.ins().icmp(IntCC::Equal, value, wanted);
            let other = b.create_block();
            b.ins().brif(same, yes, &[], other, &[]);
            b.switch_to_block(other);
            b.ins().brif(wanted, compare, &[], next_node, &[]);
            b.switch_to_block(compare);
            let found = b.ins().call(callees[0], &[wanted, value, status, arena]);
            let equal = b.inst_results(found)[0];
            leave_if_thrown(b, status);
            b.ins().brif(equal, yes, &[], next_node, &[]);
            b.switch_to_block(next_node);
            let next = load(b, node, NEXT);
            b.ins().jump(walk, &[next.into()]);
            b.switch_to_block(next_bin);
            let next_j = b.ins().iadd_imm_s(j, 1);
            b.ins().jump(bins, &[next_j.into()]);
            b.switch_to_block(yes);
            b.ins().return_(&[one]);
            b.switch_to_block(none);
            b.ins().return_(&[zero]);
        })?;
        // A tree walks its nodes in order, as `TreeMap.containsValue` does.
        let contains_value = self.tree_or(
            4,
            contains_value,
            &[tree_first, tree_next, equals],
            |b, params, callees| {
                let (map, wanted, status, arena) = (params[0], params[1], params[2], params[3]);
                let zero = b.ins().iconst(types::I64, 0);
                let one = b.ins().iconst(types::I64, 1);
                let found = b.ins().call(callees[0], &[map, zero]);
                let first = b.inst_results(found)[0];
                let walk = b.create_block();
                let node = b.append_block_param(walk, types::I64);
                let check = b.create_block();
                let other = b.create_block();
                let compare = b.create_block();
                let next_node = b.create_block();
                let yes = b.create_block();
                let none = b.create_block();
                b.ins().jump(walk, &[first.into()]);
                b.switch_to_block(walk);
                b.ins().brif(node, check, &[], none, &[]);
                b.switch_to_block(check);
                let value = load(b, node, VALUE);
                let same = b.ins().icmp(IntCC::Equal, value, wanted);
                b.ins().brif(same, yes, &[], other, &[]);
                b.switch_to_block(other);
                b.ins().brif(wanted, compare, &[], next_node, &[]);
                b.switch_to_block(compare);
                let found = b.ins().call(callees[2], &[wanted, value, status, arena]);
                let equal = b.inst_results(found)[0];
                leave_if_thrown(b, status);
                b.ins().brif(equal, yes, &[], next_node, &[]);
                b.switch_to_block(next_node);
                let found = b.ins().call(callees[1], &[node]);
                let next = b.inst_results(found)[0];
                b.ins().jump(walk, &[next.into()]);
                b.switch_to_block(yes);
                b.ins().return_(&[one]);
                b.switch_to_block(none);
                b.ins().return_(&[zero]);
            },
        )?;
        let set_ids = [ids.hash_set, ids.linked_set];
        // A view's `contains`: a key, a value, or (not reproduced) an entry.
        let view_contains = self.map_helper(
            4,
            types::I64,
            &[spread, find, contains_value],
            |b, params, callees| {
                let (view, wanted, status, arena) = (params[0], params[1], params[2], params[3]);
                let (map, kind) = parts(b, view, set_ids);
                let keys = b.create_block();
                let values = b.create_block();
                let entries = b.create_block();
                let is_key = b.ins().icmp_imm_s(IntCC::Equal, kind, KEYS);
                let not_key = b.create_block();
                b.ins().brif(is_key, keys, &[], not_key, &[]);
                b.switch_to_block(not_key);
                let is_value = b.ins().icmp_imm_s(IntCC::Equal, kind, VALUES);
                b.ins().brif(is_value, values, &[], entries, &[]);
                b.switch_to_block(keys);
                let found = b.ins().call(callees[0], &[wanted, status, arena]);
                let hash = b.inst_results(found)[0];
                leave_if_thrown(b, status);
                let found = b
                    .ins()
                    .call(callees[1], &[map, wanted, hash, status, arena]);
                let node = b.inst_results(found)[0];
                let present = b.ins().icmp_imm_s(IntCC::NotEqual, node, 0);
                let present = b.ins().uextend(types::I64, present);
                b.ins().return_(&[present]);
                b.switch_to_block(values);
                let found = b.ins().call(callees[2], &[map, wanted, status, arena]);
                let present = b.inst_results(found)[0];
                b.ins().return_(&[present]);
                b.switch_to_block(entries);
                let code = b.ins().iconst(types::I32, super::unsupported_code());
                b.ins().store(MemFlagsData::new(), code, status, 0);
                let zero = b.ins().iconst(types::I64, 0);
                b.ins().return_(&[zero]);
            },
        )?;
        let mut compute = Vec::new();
        for mode in [
            Compute::IfAbsent,
            Compute::IfPresent,
            Compute::Always,
            Compute::Merge,
        ] {
            let hashed = self.map_helper(
                6,
                types::I64,
                &[
                    spread,
                    same,
                    resize,
                    remove,
                    access,
                    find,
                    functions[0],
                    functions[1],
                ],
                |b, params, callees| emit_compute(b, mode, params, callees, node_id),
            )?;
            compute.push(self.tree_or(
                6,
                hashed,
                &[find, put, remove, functions[0], functions[1]],
                |b, params, callees| emit_tree_compute(b, mode, params, callees),
            )?);
        }
        Ok(MapHelpers {
            compute: [compute[0], compute[1], compute[2], compute[3]],
            compare,
            tree_first,
            tree_near,
            spread,
            find,
            put,
            remove,
            clear,
            snapshot,
            access,
            contains_value,
            view_contains,
        })
    }

    /// A helper that runs `tree` for a `TreeMap` and `hashed` for every other map, with the
    /// same parameters; `tree` gets `callees` and returns itself.
    fn tree_or(
        &mut self,
        arguments: usize,
        hashed: FuncId,
        callees: &[FuncId],
        tree: impl FnOnce(&mut FunctionBuilder<'_>, &[Value], &[FuncRef]),
    ) -> Result<FuncId> {
        let mut all = vec![hashed];
        all.extend_from_slice(callees);
        self.map_helper(arguments, types::I64, &all, |b, params, callees| {
            let mark = load(b, params[0], LINKED);
            let is_tree = b.ins().icmp_imm_s(IntCC::Equal, mark, TREE);
            let tree_block = b.create_block();
            let hashed_block = b.create_block();
            b.ins().brif(is_tree, tree_block, &[], hashed_block, &[]);
            b.switch_to_block(hashed_block);
            let found = b.ins().call(callees[0], params);
            let value = b.inst_results(found)[0];
            b.ins().return_(&[value]);
            b.switch_to_block(tree_block);
            tree(b, params, &callees[1..]);
        })
    }

    /// `TreeMap.compare(a, b)`: the comparator, or the natural order of the boxes, strings and
    /// the classes that implement `Comparable`. A null `a` in natural order is a
    /// `NullPointerException`, and a box or string compared with another class a
    /// `ClassCastException`.
    fn compare_helper(&mut self, comparisons: [FuncId; 2], runtime: [FuncId; 2]) -> Result<FuncId> {
        use super::boxes::BoxType;
        let string_id = self.string_id;
        let boxes: Vec<(i64, i64)> = [
            (BoxType::Integer, 0),
            (BoxType::Long, 1),
            (BoxType::Short, 2),
            (BoxType::Byte, 3),
            (BoxType::Character, 4),
            (BoxType::Boolean, 5),
        ]
        .into_iter()
        .map(|(kind, code)| (self.box_ids[&kind], code))
        .collect();
        self.map_helper(
            5,
            types::I64,
            &[comparisons[0], comparisons[1], runtime[0], runtime[1]],
            |b, params, callees| {
                let (map, a, other, status, arena) =
                    (params[0], params[1], params[2], params[3], params[4]);
                let fail = |b: &mut FunctionBuilder<'_>, condition: Value, code: i64| {
                    let refuse = b.create_block();
                    let next = b.create_block();
                    b.ins().brif(condition, refuse, &[], next, &[]);
                    b.switch_to_block(refuse);
                    let code = b.ins().iconst(types::I32, code);
                    b.ins().store(MemFlagsData::new(), code, status, 0);
                    let zero = b.ins().iconst(types::I64, 0);
                    b.ins().return_(&[zero]);
                    b.switch_to_block(next);
                };
                let comparator = load(b, map, COMPARATOR);
                let given = b.create_block();
                let natural = b.create_block();
                b.ins().brif(comparator, given, &[], natural, &[]);
                b.switch_to_block(given);
                let found = b
                    .ins()
                    .call(callees[0], &[comparator, a, other, status, arena]);
                let result = b.inst_results(found)[0];
                b.ins().return_(&[result]);
                b.switch_to_block(natural);
                let missing = b.ins().icmp_imm_s(IntCC::Equal, a, 0);
                fail(b, missing, 2);
                let class = load(b, a, 0);
                let mut switch = cranelift_frontend::Switch::new();
                let comparable = b.create_block();
                let string_block = b.create_block();
                switch.set_entry(string_id as u128, string_block);
                let box_blocks: Vec<_> = boxes
                    .iter()
                    .map(|&(id, code)| {
                        let block = b.create_block();
                        switch.set_entry(id as u128, block);
                        (block, code)
                    })
                    .collect();
                switch.emit(b, class, comparable);
                b.switch_to_block(comparable);
                let found = b.ins().call(callees[1], &[a, other, status, arena]);
                let result = b.inst_results(found)[0];
                b.ins().return_(&[result]);
                // `compareTo(Object)` casts its argument, then reads it.
                let same_class = |b: &mut FunctionBuilder<'_>| {
                    let missing = b.ins().icmp_imm_s(IntCC::Equal, other, 0);
                    fail(b, missing, 2);
                    let theirs = load(b, other, 0);
                    let different = b.ins().icmp(IntCC::NotEqual, theirs, class);
                    fail(b, different, CLASS_CAST);
                };
                b.switch_to_block(string_block);
                same_class(b);
                let found = b.ins().call(callees[3], &[a, other]);
                let result = b.inst_results(found)[0];
                b.ins().return_(&[result]);
                for (block, code) in box_blocks {
                    b.switch_to_block(block);
                    same_class(b);
                    let code = b.ins().iconst(types::I64, code);
                    let found = b.ins().call(callees[2], &[code, a, other]);
                    let result = b.inst_results(found)[0];
                    b.ins().return_(&[result]);
                }
            },
        )
    }

    /// A `LinkedHashMap` or `LinkedHashSet` keeps its insertion order: its constructor marks it.
    fn mark_linked(&self, b: &mut FunctionBuilder<'_>, this: Value) {
        let class = load(b, this, 0);
        let map = b
            .ins()
            .icmp_imm_s(IntCC::Equal, class, self.map_ids.linked_map);
        let set = b
            .ins()
            .icmp_imm_s(IntCC::Equal, class, self.map_ids.linked_set);
        let linked = b.ins().bor(map, set);
        let linked = b.ins().uextend(types::I64, linked);
        store(b, linked, this, LINKED);
    }

    /// `HashMap.remove(key)` for an iterator's `remove`.
    pub(super) fn remove_key(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        map: Value,
        key: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        let remove = self.maps()?.remove;
        self.call_helper(b, remove, &[map, key, status, arena], status, result);
        Ok(())
    }

    /// The function that lists a map's keys, values or nodes in iteration order.
    pub(super) fn snapshot_function(&self) -> Result<FuncId> {
        Ok(self.maps()?.snapshot)
    }

    fn maps(&self) -> Result<&MapHelpers> {
        Ok(self.map_helpers.as_ref().ok_or("funciones de mapas")?)
    }

    fn call_helper(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        helper: FuncId,
        arguments: &[Value],
        status: Value,
        result: Kind,
    ) -> Value {
        let helper = self.module.declare_func_in_func(helper, b.func);
        let found = b.ins().call(helper, arguments);
        let value = b.inst_results(found)[0];
        super::propagate(b, status, result);
        value
    }

    /// A view's iterator: a snapshot list's iterator that also checks the map.
    pub(super) fn view_iterator(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        view: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<Value> {
        let (map, kind) = parts(b, view, [self.map_ids.hash_set, self.map_ids.linked_set]);
        let snapshot = self.maps()?.snapshot;
        // The snapshot keeps the nodes, so `remove` can find the key of what `next` returned.
        let nodes = b.ins().iconst(types::I64, ENTRIES);
        let list = self.call_helper(b, snapshot, &[map, nodes, status, arena], status, result);
        let size = b
            .ins()
            .iconst(types::I64, i64::from(collections::ITERATOR_BYTES));
        let iterator = super::allocate(b, arena, status, result, size);
        let id = b.ins().iconst(types::I64, self.map_ids.iterator);
        store(b, id, iterator, 0);
        store(b, list, iterator, LIST);
        let zero = b.ins().iconst(types::I64, 0);
        store(b, zero, iterator, EXPECTED);
        store(b, map, iterator, MAP);
        let mods = load(b, map, MODS);
        store(b, mods, iterator, MAP_EXPECTED);
        store(b, kind, iterator, collections::KIND);
        Ok(iterator)
    }

    pub(super) fn view_size(&self, b: &mut FunctionBuilder<'_>, view: Value, empty: bool) -> Value {
        let (map, _) = parts(b, view, [self.map_ids.hash_set, self.map_ids.linked_set]);
        let size = load(b, map, SIZE);
        if empty {
            let none = b.ins().icmp_imm_s(IntCC::Equal, size, 0);
            b.ins().uextend(types::I32, none)
        } else {
            b.ins().ireduce(types::I32, size)
        }
    }

    pub(super) fn view_contains(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        view: Value,
        wanted: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<Value> {
        let helper = self.maps()?.view_contains;
        let found = self.call_helper(b, helper, &[view, wanted, status, arena], status, result);
        Ok(b.ins().ireduce(types::I32, found))
    }

    /// `Set.add`: a set puts the element with itself as the hidden value; a view refuses.
    pub(super) fn set_add(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        this: Value,
        element: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<Value> {
        let class = load(b, this, 0);
        let hash_set = b
            .ins()
            .icmp_imm_s(IntCC::Equal, class, self.map_ids.hash_set);
        let linked_set = b
            .ins()
            .icmp_imm_s(IntCC::Equal, class, self.map_ids.linked_set);
        let is_set = b.ins().bor(hash_set, linked_set);
        let is_view = b.ins().icmp_imm_s(IntCC::Equal, is_set, 0);
        collections::fail_if(b, is_view, status, result, UNSUPPORTED_OPERATION);
        let put = self.maps()?.put;
        let zero = b.ins().iconst(types::I64, 0);
        let old = self.call_helper(
            b,
            put,
            &[this, element, this, zero, status, arena],
            status,
            result,
        );
        let added = b.ins().icmp_imm_s(IntCC::Equal, old, 0);
        Ok(b.ins().uextend(types::I32, added))
    }

    /// `Set.remove`: removes the key from the map; a values or entries view is not reproduced.
    pub(super) fn set_remove(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        this: Value,
        element: Value,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<Value> {
        let (map, kind) = parts(b, this, [self.map_ids.hash_set, self.map_ids.linked_set]);
        let other = b.ins().icmp_imm_s(IntCC::NotEqual, kind, KEYS);
        collections::fail_if(b, other, status, result, UNSUPPORTED);
        let remove = self.maps()?.remove;
        let node = self.call_helper(b, remove, &[map, element, status, arena], status, result);
        let removed = b.ins().icmp_imm_s(IntCC::NotEqual, node, 0);
        Ok(b.ins().uextend(types::I32, removed))
    }

    /// `clear` on a set or a view empties the map.
    pub(super) fn view_clear(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        this: Value,
        status: Value,
        result: Kind,
    ) -> Result<()> {
        let (map, _) = parts(b, this, [self.map_ids.hash_set, self.map_ids.linked_set]);
        let clear = self.maps()?.clear;
        self.call_helper(b, clear, &[map], status, result);
        Ok(())
    }

    #[expect(clippy::too_many_lines)]
    pub(super) fn map_call(
        &mut self,
        b: &mut FunctionBuilder<'_>,
        call: MapCall,
        stack: &mut Vec<Value>,
        status: Value,
        arena: Value,
        result: Kind,
    ) -> Result<()> {
        use MapCall as M;
        let arguments = stack.split_off(stack.len() - call.signature().0.len());
        let this = stack.pop().ok_or("pila vacía")?;
        super::null_check(b, status, result, this);
        match call {
            M::Put
            | M::PutIfAbsent
            | M::Remove
            | M::Clear
            | M::SetAdd
            | M::SetRemove
            | M::ViewClear
            | M::ComputeIfAbsent
            | M::ComputeIfPresent
            | M::Compute
            | M::Merge
            | M::EntrySetValue => self.guard_mutation(b, arena, status, result, this)?,
            // A map in access order moves the node it reads.
            M::Get | M::GetOrDefault => {
                let order = b.ins().load(types::I64, MemFlagsData::new(), this, LINKED);
                let moves = b.ins().icmp_imm_s(IntCC::Equal, order, ACCESS_ORDER);
                let guard = b.create_block();
                let next = b.create_block();
                b.ins().brif(moves, guard, &[], next, &[]);
                b.switch_to_block(guard);
                self.guard_mutation(b, arena, status, result, this)?;
                b.ins().jump(next, &[]);
                b.switch_to_block(next);
            }
            _ => {}
        }
        let value = match call {
            M::Init => {
                self.mark_linked(b, this);
                None
            }
            M::TreeInit | M::TreeInitComparator => {
                let mark = b.ins().iconst(types::I64, TREE);
                store(b, mark, this, LINKED);
                if call == M::TreeInitComparator {
                    store(b, arguments[0], this, COMPARATOR);
                }
                None
            }
            M::FirstKey | M::LastKey => {
                let first = self.maps()?.tree_first;
                let last = b.ins().iconst(types::I64, i64::from(call == M::LastKey));
                let node = self.call_helper(b, first, &[this, last], status, result);
                let empty = b.ins().icmp_imm_s(IntCC::Equal, node, 0);
                collections::fail_if(b, empty, status, result, NO_SUCH_ELEMENT);
                Some(load(b, node, KEY))
            }
            M::NearKey(mode) => {
                let (near, compare) = (self.maps()?.tree_near, self.maps()?.compare);
                let compare = self.module.declare_func_in_func(compare, b.func);
                let compare = b.ins().func_addr(types::I64, compare);
                let mode = b.ins().iconst(types::I64, mode);
                let node = self.call_helper(
                    b,
                    near,
                    &[this, arguments[0], mode, compare, status, arena],
                    status,
                    result,
                );
                let found = b.create_block();
                let joined = b.create_block();
                let key = b.append_block_param(joined, types::I64);
                b.ins().brif(node, found, &[], joined, &[node.into()]);
                b.switch_to_block(found);
                let stored = load(b, node, KEY);
                b.ins().jump(joined, &[stored.into()]);
                b.switch_to_block(joined);
                Some(key)
            }
            M::InitCapacity | M::InitLoad | M::InitAccess => {
                self.mark_linked(b, this);
                let asked = arguments[0];
                let negative = b.ins().icmp_imm_s(IntCC::SignedLessThan, asked, 0);
                collections::fail_if(b, negative, status, result, ILLEGAL_ARGUMENT);
                // `tableSizeFor`: the next power of two, at least 1 and at most 2^30.
                let asked = b.ins().sextend(types::I64, asked);
                let maximum = b.ins().iconst(types::I64, MAXIMUM_CAPACITY);
                let asked = b.ins().smin(asked, maximum);
                let minus = b.ins().iadd_imm_s(asked, -1);
                let small = b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, asked, 1);
                let zeros = b.ins().clz(minus);
                let sixty_four = b.ins().iconst(types::I64, 64);
                let bits = b.ins().isub(sixty_four, zeros);
                let one = b.ins().iconst(types::I64, 1);
                let power = b.ins().ishl(one, bits);
                let threshold = b.ins().select(small, one, power);
                if call != M::InitCapacity {
                    // `loadFactor <= 0 || Float.isNaN(loadFactor)` is refused.
                    let factor = arguments[1];
                    let zero = b
                        .ins()
                        .f32const(cranelift_codegen::ir::immediates::Ieee32::with_float(0.0));
                    let positive = b.ins().fcmp(
                        cranelift_codegen::ir::condcodes::FloatCC::GreaterThan,
                        factor,
                        zero,
                    );
                    let refused = b.ins().icmp_imm_s(IntCC::Equal, positive, 0);
                    collections::fail_if(b, refused, status, result, ILLEGAL_ARGUMENT);
                    let bits = b.ins().bitcast(types::I32, MemFlagsData::new(), factor);
                    b.ins().store(MemFlagsData::new(), bits, this, LOAD);
                }
                if call == M::InitAccess {
                    let linked = load(b, this, LINKED);
                    let access = b.ins().uextend(types::I64, arguments[2]);
                    let order = b.ins().iadd(linked, access);
                    store(b, order, this, LINKED);
                }
                store(b, threshold, this, THRESHOLD);
                None
            }
            M::Put | M::PutIfAbsent => {
                let put = self.maps()?.put;
                let only = b
                    .ins()
                    .iconst(types::I64, i64::from(call == M::PutIfAbsent));
                Some(self.call_helper(
                    b,
                    put,
                    &[this, arguments[0], arguments[1], only, status, arena],
                    status,
                    result,
                ))
            }
            M::Get | M::GetOrDefault | M::ContainsKey => {
                let (spread, find) = (self.maps()?.spread, self.maps()?.find);
                let hash =
                    self.call_helper(b, spread, &[arguments[0], status, arena], status, result);
                let node = self.call_helper(
                    b,
                    find,
                    &[this, arguments[0], hash, status, arena],
                    status,
                    result,
                );
                if call == M::ContainsKey {
                    let present = b.ins().icmp_imm_s(IntCC::NotEqual, node, 0);
                    Some(b.ins().uextend(types::I32, present))
                } else {
                    let found = b.create_block();
                    let joined = b.create_block();
                    let value = b.append_block_param(joined, types::I64);
                    let fallback = if call == M::Get {
                        b.ins().iconst(types::I64, 0)
                    } else {
                        arguments[1]
                    };
                    b.ins().brif(node, found, &[], joined, &[fallback.into()]);
                    b.switch_to_block(found);
                    let access = self.maps()?.access;
                    let access = self.module.declare_func_in_func(access, b.func);
                    b.ins().call(access, &[this, node]);
                    let stored = load(b, node, VALUE);
                    b.ins().jump(joined, &[stored.into()]);
                    b.switch_to_block(joined);
                    Some(value)
                }
            }
            M::ContainsValue => {
                let helper = self.maps()?.contains_value;
                let found = self.call_helper(
                    b,
                    helper,
                    &[this, arguments[0], status, arena],
                    status,
                    result,
                );
                Some(b.ins().ireduce(types::I32, found))
            }
            M::Remove => {
                let remove = self.maps()?.remove;
                let node = self.call_helper(
                    b,
                    remove,
                    &[this, arguments[0], status, arena],
                    status,
                    result,
                );
                let found = b.create_block();
                let joined = b.create_block();
                let value = b.append_block_param(joined, types::I64);
                b.ins().brif(node, found, &[], joined, &[node.into()]);
                b.switch_to_block(found);
                let stored = load(b, node, VALUE);
                b.ins().jump(joined, &[stored.into()]);
                b.switch_to_block(joined);
                Some(value)
            }
            M::ComputeIfAbsent | M::ComputeIfPresent | M::Compute | M::Merge => {
                let mode = match call {
                    M::ComputeIfAbsent => 0,
                    M::ComputeIfPresent => 1,
                    M::Compute => 2,
                    _ => 3,
                };
                let helper = self.maps()?.compute[mode];
                let zero = b.ins().iconst(types::I64, 0);
                let (value, function) = if call == M::Merge {
                    (arguments[1], arguments[2])
                } else {
                    (zero, arguments[1])
                };
                Some(self.call_helper(
                    b,
                    helper,
                    &[this, arguments[0], value, function, status, arena],
                    status,
                    result,
                ))
            }
            M::Size | M::IsEmpty => {
                let size = load(b, this, SIZE);
                Some(if call == M::IsEmpty {
                    let none = b.ins().icmp_imm_s(IntCC::Equal, size, 0);
                    b.ins().uextend(types::I32, none)
                } else {
                    b.ins().ireduce(types::I32, size)
                })
            }
            M::Clear => {
                let clear = self.maps()?.clear;
                self.call_helper(b, clear, &[this], status, result);
                None
            }
            M::KeySet | M::Values | M::EntrySet => {
                let size = b.ins().iconst(types::I64, i64::from(VIEW_BYTES));
                let view = super::allocate(b, arena, status, result, size);
                let (id, kind) = match call {
                    M::KeySet => (self.map_ids.set_view, KEYS),
                    M::Values => (self.map_ids.values_view, VALUES),
                    _ => (self.map_ids.set_view, ENTRIES),
                };
                let id = b.ins().iconst(types::I64, id);
                store(b, id, view, 0);
                store(b, this, view, VIEW_MAP);
                let kind = b.ins().iconst(types::I64, kind);
                store(b, kind, view, VIEW_KIND);
                Some(view)
            }
            M::EntryKey => Some(load(b, this, KEY)),
            M::EntryValue => Some(load(b, this, VALUE)),
            M::EntrySetValue => {
                let old = load(b, this, VALUE);
                store(b, arguments[0], this, VALUE);
                Some(old)
            }
            M::ViewIterator => Some(self.view_iterator(b, this, status, arena, result)?),
            M::ViewSize => Some(self.view_size(b, this, false)),
            M::ViewIsEmpty => Some(self.view_size(b, this, true)),
            M::SetAdd => Some(self.set_add(b, this, arguments[0], status, arena, result)?),
            M::SetRemove => Some(self.set_remove(b, this, arguments[0], status, arena, result)?),
            M::ViewClear => {
                self.view_clear(b, this, status, result)?;
                None
            }
            M::ViewContains => {
                Some(self.view_contains(b, this, arguments[0], status, arena, result)?)
            }
        };
        stack.extend(value);
        Ok(())
    }
}
