//! Minecraft's values (positions, boxes, equipment slots…) where the module compiles their
//! classes itself, as for a 1.21.1 mod (`remap::official`): the server makes the module's own
//! object where it gives one, and reads the module's where it takes one.

use super::{MODULE, Object, add, constant};
use pumpkin_data::BlockDirection;
use pumpkin_hybrid_compat::aot::general_runtime::{GeneralModule, in_permanent, read_array, retain_word};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

pub(super) const HELPERS: &str = "pumpkin/codecs/Entities";
const POS: &str = "net/minecraft/core/BlockPos";
const VEC3I: &str = "net/minecraft/core/Vec3i";
const VEC3: &str = "net/minecraft/world/phys/Vec3";
const AABB: &str = "net/minecraft/world/phys/AABB";
const CHUNK: &str = "net/minecraft/world/level/ChunkPos";
const HIT: &str = "net/minecraft/world/phys/HitResult";
const BLOCK_HIT: &str = "net/minecraft/world/phys/BlockHitResult";
const SHAPE: &str = "net/minecraft/world/phys/shapes/VoxelShape";
const DIRECTION: &str = "net/minecraft/core/Direction";
const SLOT: &str = "net/minecraft/world/entity/EquipmentSlot";
/// Vanilla's slots by ordinal.
const SLOTS: [&str; 7] = ["MAINHAND", "OFFHAND", "FEET", "LEGS", "CHEST", "HEAD", "BODY"];
const CORNERS: [&str; 6] = ["minX", "minY", "minZ", "maxX", "maxY", "maxZ"];

/// `pumpkin.codecs.Entities.<name>(…)`, `None` when it fails, which the log names.
pub(super) fn helper(name: &str, descriptor: &str, arguments: &[i64]) -> Option<i64> {
    helper_of(HELPERS, name, descriptor, arguments)
}

/// The same of another class of `pumpkin.codecs`.
pub(super) fn helper_of(class: &str, name: &str, descriptor: &str, arguments: &[i64]) -> Option<i64> {
    let simple = class.rsplit('/').next().unwrap_or(class);
    match MODULE.get()?.call(class, name, descriptor, arguments) {
        Ok((0, word)) => Some(word),
        Ok((status, _)) => {
            super::warn(&format!("{simple}.{name} terminó con el estado {status}"));
            super::trace_last_calls();
            None
        }
        Err(error) => {
            super::warn(&format!("{simple}.{name}: {error}"));
            None
        }
    }
}

fn bits(value: f64) -> i64 {
    value.to_bits() as i64
}

/// A `Vec3` of the module, or the server's object where it compiles none.
pub(super) fn vec3(x: f64, y: f64, z: f64) -> i64 {
    add(Object::Vec3(x, y, z))
}

/// The module's object of a server value; `None` for what stays the server's.
pub(super) fn of_server(object: &Object) -> Option<i64> {
    if let Object::Entity(entity) = object {
        return super::living::word_of(entity.as_ref());
    }
    // Read before the module is asked: most objects are none of these.
    if !matches!(
        object,
        Object::Pos(..) | Object::Vec3(..) | Object::Aabb(_) | Object::ChunkPos(..) | Object::Hit(..) | Object::Equipment(_) | Object::Shape(_) | Object::FullShape
            | Object::Direction(_) | Object::Axis(_) | Object::Plane(_) | Object::AxisDirection(_)
    ) {
        return None;
    }
    let module: &GeneralModule = MODULE.get()?;
    match *object {
        Object::Direction(side) => direction(0, side as u8),
        Object::Axis(axis) => direction(1, axis),
        Object::Plane(plane) => direction(2, plane),
        Object::AxisDirection(positive) => direction(3, u8::from(!positive)),
        Object::Shape(ref boxes) => shape(boxes),
        Object::FullShape => shape(&[[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]),
        Object::Pos(x, y, z) => module.make(POS, &[("x", x.into()), ("y", y.into()), ("z", z.into())]),
        Object::Vec3(x, y, z) => module.make(VEC3, &[("x", bits(x)), ("y", bits(y)), ("z", bits(z))]),
        Object::Aabb(corners) => {
            let fields: Vec<(&str, i64)> = CORNERS.into_iter().zip(corners.map(bits)).collect();
            module.make(AABB, &fields)
        }
        Object::ChunkPos(x, z) => module.make(CHUNK, &[("x", x.into()), ("z", z.into())]),
        // On the block's top, which its hook does not say.
        Object::Hit(x, y, z) => {
            if !module.compiles(BLOCK_HIT) {
                return None;
            }
            let location = vec3(f64::from(x) + 0.5, f64::from(y) + 1.0, f64::from(z) + 0.5);
            block_hit(location, BlockDirection::Up, (x, y, z), false)
        }
        Object::Equipment(name) => {
            module.compiles(SLOT).then_some(())?;
            let ordinal = SLOTS.iter().position(|slot| *slot == name)?;
            helper("slot", "(I)Ljava/lang/Object;", &[ordinal as i64])
        }
        _ => None,
    }
}

/// The module's constant of `Direction` or one of its enums (`Entities.direction`).
fn direction(kind: u8, ordinal: u8) -> Option<i64> {
    static KNOWN: Mutex<[[i64; 6]; 4]> = Mutex::new([[0; 6]; 4]);
    MODULE.get()?.compiles(DIRECTION).then_some(())?;
    let at = (usize::from(kind), usize::from(ordinal));
    let known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner)[at.0][at.1];
    if known != 0 {
        return Some(known);
    }
    let word = helper("direction", "(II)Ljava/lang/Object;", &[kind.into(), ordinal.into()])?;
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)[at.0][at.1] = word;
    Some(word)
}

/// The module's `VoxelShape` of some boxes. A block's is asked for each tick of each entity
/// that touches it, so those that last are kept.
pub(super) fn shape(boxes: &[[f64; 6]]) -> Option<i64> {
    static KNOWN: LazyLock<Mutex<HashMap<Vec<u64>, i64>>> = LazyLock::new(Mutex::default);
    MODULE.get()?.compiles(SHAPE).then_some(())?;
    let lasts = in_permanent();
    let key: Vec<u64> = boxes.iter().flatten().map(|corner| corner.to_bits()).collect();
    if lasts && let Some(&word) = KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get(&key) {
        return Some(word);
    }
    let mut made = 0;
    for one in boxes {
        let mut arguments = one.map(bits).to_vec();
        arguments.push(made);
        made = helper("box", "(DDDDDDLjava/lang/Object;)Ljava/lang/Object;", &arguments)?;
    }
    if made == 0 {
        made = helper("noShape", "()Ljava/lang/Object;", &[])?;
    }
    if lasts {
        retain_word(made);
        KNOWN.lock().unwrap_or_else(PoisonError::into_inner).insert(key, made);
    }
    Some(made)
}

/// The module's `BlockHitResult`.
pub(super) fn block_hit(location: i64, side: BlockDirection, (x, y, z): (i32, i32, i32), miss: bool) -> Option<i64> {
    let side = constant(Object::Direction(side), |known| matches!(known, Object::Direction(other) if *other == side));
    MODULE.get()?.make(
        BLOCK_HIT,
        &[("location", location), ("direction", side), ("blockPos", add(Object::Pos(x, y, z))), ("miss", miss.into()), ("inside", 0)],
    )
}

/// What the server reads a module's object as.
pub(super) fn of_module(word: i64) -> Option<Object> {
    let module = MODULE.get()?;
    let (class, _) = module.class_of(word)?;
    let int = |of: &str, field: &str| module.field(word, of, field).map(|value| value as i32);
    let double = |of: &str, field: &str| module.field(word, of, field).map(|value| f64::from_bits(value as u64));
    Some(match class {
        POS | VEC3I | "net/minecraft/core/BlockPos$MutableBlockPos" | "net/minecraft/core/SectionPos" => {
            Object::Pos(int(VEC3I, "x")?, int(VEC3I, "y")?, int(VEC3I, "z")?)
        }
        VEC3 => Object::Vec3(double(VEC3, "x")?, double(VEC3, "y")?, double(VEC3, "z")?),
        AABB => {
            let mut corners = [0.0; 6];
            for (corner, field) in corners.iter_mut().zip(CORNERS) {
                *corner = double(AABB, field)?;
            }
            Object::Aabb(corners)
        }
        CHUNK => Object::ChunkPos(int(CHUNK, "x")?, int(CHUNK, "z")?),
        BLOCK_HIT => match of_module(module.field(word, BLOCK_HIT, "blockPos")?)? {
            Object::Pos(x, y, z) => Object::Hit(x, y, z),
            _ => return None,
        },
        DIRECTION => Object::Direction(match module.enum_name(word)?.as_str() {
            "DOWN" => BlockDirection::Down,
            "UP" => BlockDirection::Up,
            "NORTH" => BlockDirection::North,
            "SOUTH" => BlockDirection::South,
            "WEST" => BlockDirection::West,
            _ => BlockDirection::East,
        }),
        "net/minecraft/core/Direction$Plane" => Object::Plane(u8::from(module.enum_name(word)? == "VERTICAL")),
        "net/minecraft/core/Direction$AxisDirection" => Object::AxisDirection(module.enum_name(word)? == "POSITIVE"),
        _ if class.starts_with("net/minecraft/core/Direction$Axis") => {
            Object::Axis(["X", "Y", "Z"].iter().position(|axis| module.enum_name(word).as_deref() == Some(*axis))? as u8)
        }
        SLOT => {
            let name = module.enum_name(word)?;
            Object::Equipment(SLOTS.into_iter().find(|slot| *slot == name)?)
        }
        _ if class.starts_with("net/minecraft/world/phys/shapes/") && class.ends_with("Shape") => {
            let corners = read_array(helper("boxes", "(Ljava/lang/Object;)[D", &[word])?)?;
            Object::Shape(
                corners
                    .chunks_exact(6)
                    .map(|one| std::array::from_fn(|at| f64::from_bits(one[at] as u64)))
                    .collect(),
            )
        }
        _ => Object::Entity(super::living::of_word(word)?),
    })
}

/// Where a module's `HitResult` is.
#[allow(dead_code)]
pub(super) fn hit_location(word: i64) -> Option<Object> {
    of_module(MODULE.get()?.field(word, HIT, "location")?)
}
