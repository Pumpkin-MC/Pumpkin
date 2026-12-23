//! An End city's layout when a mod redirects `EndCityPieces.startHouseTower`: the mod's code
//! runs on the generation thread with the structure's random and builds its pieces on the
//! server, which the engine then places as vanilla's.

use super::{
    END_CITY_REDIRECT, MODULE, Object, add, argument, position, rotation_word, run, together,
};
use pumpkin_data::Rotation;
use pumpkin_hybrid_compat::aot::general_runtime::{array_list, list_push, read_list};
use pumpkin_util::{
    math::{block_box::BlockBox, vector3::Vector3},
    random::{RandomGenerator, RandomImpl},
};
use pumpkin_world::generation::structure::structures::end_city::{
    EndCityPieceSpec, piece_box, vanilla_layout,
};
use std::{
    cell::RefCell,
    rc::Rc,
    sync::{Mutex, PoisonError},
};

/// Worlds generate their structures on several threads, and a module runs one call at a time:
/// its class initializations and permanent arena are shared.
static LAYOUTS: Mutex<()> = Mutex::new(());

thread_local! {
    /// With `PUMPKIN_AOT_TRACE`, the last slot the layout called, for a layout that fails.
    static LAST: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Whether `PUMPKIN_AOT_TRACE` asks for the layouts and their failures on standard error.
fn tracing() -> bool {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("PUMPKIN_AOT_TRACE").is_some())
}

/// An `EndCityPiece`: where its template goes, its box and its generation depth, which the
/// layout moves and tags.
pub(super) struct CityPiece {
    spec: EndCityPieceSpec,
    bounding: BlockBox,
    depth: i32,
}

impl CityPiece {
    fn new(spec: EndCityPieceSpec) -> Option<Self> {
        let bounding = piece_box(&spec.template, spec.position, spec.rotation)?;
        Some(Self {
            spec,
            bounding,
            depth: 0,
        })
    }
}

fn piece(word: i64) -> Option<Rc<RefCell<CityPiece>>> {
    match argument(word)? {
        Object::CityPiece(piece) => Some(piece),
        _ => None,
    }
}

fn of(object: Option<Object>) -> Option<Rc<RefCell<CityPiece>>> {
    match object? {
        Object::CityPiece(piece) => Some(piece),
        _ => None,
    }
}

pub(super) fn rotation(word: i64) -> Option<Rotation> {
    match argument(word)? {
        Object::Rotation(rotation) => Some(rotation),
        _ => None,
    }
}

fn pos(at: Vector3<i32>) -> i64 {
    add(Object::Pos(at.x, at.y, at.z))
}

/// The pieces the mod's redirect lays out, `None` for no city, as vanilla when it throws.
pub(super) fn layout(
    origin: Vector3<i32>,
    rotation: Rotation,
    random: &mut RandomGenerator,
    max_y: i32,
) -> Option<Vec<EndCityPieceSpec>> {
    let (module, injection) = (MODULE.get()?, END_CITY_REDIRECT.get()?);
    let _one = LAYOUTS.lock().unwrap_or_else(PoisonError::into_inner);
    together(|| {
        let pieces = array_list()?;
        let words = [
            add(Object::EndCityStructure),
            add(Object::TemplateManager),
            pos(origin),
            rotation_word(rotation),
            pieces,
            add(Object::Random(std::ptr::from_mut(random))),
            add(Object::GenerationContext(max_y)),
        ];
        if run(module, injection, &words).is_none() {
            if tracing() {
                LAST.with(|last| eprintln!("ciudad en {origin:?}: tras {}", last.borrow()));
            }
            return None;
        }
        let specs: Option<Vec<EndCityPieceSpec>> = read_list(pieces)?
            .into_iter()
            .map(|word| Some(piece(word)?.borrow().spec.clone()))
            .collect();
        if let Some(specs) = &specs
            && tracing()
        {
            // The layout as a probe in Fabric prints it, to compare the two.
            let name = |rotation: Rotation| match rotation {
                Rotation::None => "NONE",
                Rotation::Clockwise90 => "CLOCKWISE_90",
                Rotation::Rotate180 => "CLOCKWISE_180",
                Rotation::CounterClockwise90 => "COUNTERCLOCKWISE_90",
            };
            let mut out = format!(
                "BBECPROBE {} {} {} {} {max_y} ? {}",
                origin.x,
                origin.y,
                origin.z,
                name(rotation),
                specs.len()
            );
            for spec in specs {
                let at = spec.position;
                out += &format!(
                    "\nBBECPIECE {} {} {} {} {}",
                    spec.template,
                    at.x,
                    at.y,
                    at.z,
                    name(spec.rotation)
                );
            }
            eprintln!("{out}");
        }
        specs
    })
}

/// The server's side of the layout's calls; `None` when the slot is not one of them.
#[allow(clippy::too_many_lines)]
pub(super) fn serve(
    class: &str,
    name: &str,
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    if tracing() {
        LAST.with(|last| *last.borrow_mut() = format!("{class}.{name}"));
    }
    let answer = match (class, name) {
        // Vanilla's layout, for a redirect that calls the original.
        ("EndCityPieces", "startHouseTower") => (|| {
            let origin = position(argument(arguments[1]))?.0;
            let (rotation, Object::Random(random)) =
                (rotation(arguments[2])?, argument(arguments[4])?)
            else {
                return None;
            };
            // SAFETY: the random is the layout's, alive while the redirect it was given to runs.
            let random = unsafe { &mut *random };
            for spec in vanilla_layout(origin, rotation, random)? {
                let made = CityPiece::new(spec)?;
                list_push(
                    arguments[3],
                    add(Object::CityPiece(Rc::new(RefCell::new(made)))),
                )?;
            }
            Some(0)
        })(),
        ("Structure$GenerationContext", "heightAccessor") => match this? {
            Object::GenerationContext(max_y) => Some(add(Object::HeightAccessor(max_y))),
            _ => None,
        },
        ("LevelHeightAccessor", "getMaxY") if matches!(this, Some(Object::HeightAccessor(_))) => match this? {
            Object::HeightAccessor(max_y) => Some(i64::from(max_y)),
            _ => None,
        },
        // `new EndCityPiece(manager, template, position, rotation, overwrite)`.
        ("EndCityPieces$EndCityPiece", "<init>") => (|| {
            let template = pumpkin_hybrid_compat::aot::general_runtime::read_string(arguments[1])?;
            let made = CityPiece::new(EndCityPieceSpec {
                template,
                position: position(argument(arguments[2]))?.0,
                rotation: rotation(arguments[3])?,
                overwrite: arguments[4] != 0,
            })?;
            Some(add(Object::CityPiece(Rc::new(RefCell::new(made)))))
        })(),
        // Vanilla's `findCollisionPiece`: the first piece of the list whose box meets `box`.
        ("StructurePiece", "findCollisionPiece") => (|| {
            let Object::Box(other) = argument(arguments[1])? else {
                return None;
            };
            for word in read_list(arguments[0])? {
                if piece(word)?.borrow().bounding.intersects(&other) {
                    return Some(word);
                }
            }
            Some(0)
        })(),
        (
            "EndCityPieces$EndCityPiece" | "StructurePiece" | "TemplateStructurePiece",
            "instanceof",
        ) => Some(matches!(this, Some(Object::CityPiece(_))).into()),
        ("EndCityPieces$EndCityPiece" | "StructurePiece" | "TemplateStructurePiece", _) => {
            let piece = of(this)?;
            match name {
                "getBoundingBox" => Some(add(Object::Box(piece.borrow().bounding))),
                "placeSettings" => Some(add(Object::PlaceSettings(piece.borrow().spec.rotation))),
                "templatePosition" => Some(pos(piece.borrow().spec.position)),
                "template" => Some(add(Object::Template)),
                "getGenDepth" => Some(i64::from(piece.borrow().depth)),
                "setGenDepth" => {
                    piece.borrow_mut().depth = arguments[0] as i32;
                    Some(0)
                }
                "move" => {
                    let (x, y, z) = (
                        arguments[0] as i32,
                        arguments[1] as i32,
                        arguments[2] as i32,
                    );
                    let mut piece = piece.borrow_mut();
                    piece.spec.position = piece.spec.position + Vector3::new(x, y, z);
                    piece.bounding.move_pos(x, y, z);
                    Some(0)
                }
                _ => None,
            }
        }
        ("StructurePlaceSettings", "getRotation") => match this? {
            Object::PlaceSettings(rotation) => Some(rotation_word(rotation)),
            _ => None,
        },
        // Both settings rotate around the origin without mirror: the first position rotated
        // by the first minus the second by the second.
        ("StructureTemplate", "calculateConnectedPosition") => (|| {
            let (Object::PlaceSettings(first), Object::PlaceSettings(second)) =
                (argument(arguments[0])?, argument(arguments[2])?)
            else {
                return None;
            };
            let (a, b) = (
                position(argument(arguments[1]))?.0,
                position(argument(arguments[3]))?.0,
            );
            let (ax, az) = first.rotate_offset(a.x, a.z);
            let (bx, bz) = second.rotate_offset(b.x, b.z);
            Some(pos(Vector3::new(ax - bx, a.y - b.y, az - bz)))
        })(),
        ("BoundingBox", _) => {
            let Object::Box(bounds) = this? else {
                return None;
            };
            Some(match name {
                "minX" => i64::from(bounds.min.x),
                "minY" => i64::from(bounds.min.y),
                "minZ" => i64::from(bounds.min.z),
                "maxX" => i64::from(bounds.max.x),
                "maxY" => i64::from(bounds.max.y),
                "maxZ" => i64::from(bounds.max.z),
                "getCenter" => pos(bounds.get_center()),
                _ => return Some(None),
            })
        }
        ("Rotation", "static.NONE") => Some(rotation_word(Rotation::None)),
        ("Rotation", "static.CLOCKWISE_90") => Some(rotation_word(Rotation::Clockwise90)),
        ("Rotation", "static.CLOCKWISE_180") => Some(rotation_word(Rotation::Rotate180)),
        ("Rotation", "static.COUNTERCLOCKWISE_90") => {
            Some(rotation_word(Rotation::CounterClockwise90))
        }
        ("Rotation", "getRandom") => match argument(arguments[0])? {
            // SAFETY: lent for the placement that made the object, which runs now.
            Object::Random(random) => Some(rotation_word(Rotation::from_index(unsafe { &mut *random }.next_bounded_i32(4) as u8))),
            _ => None,
        },
        // Vanilla's `getRotated`: the quarter turns add up.
        ("Rotation", "getRotated") => (|| {
            let (Object::Rotation(own), other) = (this?, rotation(arguments[0])?) else {
                return None;
            };
            Some(rotation_word(Rotation::from_index(
                (own as u8 + other as u8) % 4,
            )))
        })(),
        ("BlockPos", "static.ZERO") => Some(pos(Vector3::new(0, 0, 0))),
        ("BlockPos", "<init>") if arguments.len() >= 3 => Some(pos(Vector3::new(
            arguments[0] as i32,
            arguments[1] as i32,
            arguments[2] as i32,
        ))),
        ("BlockPos", "rotate") => (|| {
            let at = position(this)?.0;
            let (x, z) = rotation(arguments[0])?.rotate_offset(at.x, at.z);
            Some(pos(Vector3::new(x, at.y, z)))
        })(),
        ("SectionPos", "blockToSectionCoord") => Some(i64::from((arguments[0] as i32) >> 4)),
        ("Pair", "<init>" | "of") => Some(add(Object::Pair(arguments[0], arguments[1]))),
        ("Pair", "instanceof") => Some(matches!(this, Some(Object::Pair(..))).into()),
        ("BlockPos" | "Vec3i", "instanceof") => Some(matches!(this, Some(Object::Pos(..))).into()),
        ("Rotation", "instanceof") => Some(matches!(this, Some(Object::Rotation(_))).into()),
        ("BoundingBox", "instanceof") => Some(matches!(this, Some(Object::Box(_))).into()),
        ("StructurePlaceSettings", "instanceof") => {
            Some(matches!(this, Some(Object::PlaceSettings(_))).into())
        }
        // Mojang's `Pair` and Commons Lang's: the first is the key and left, the second the
        // value and right.
        ("Pair", "getFirst" | "getSecond" | "getKey" | "getValue" | "getLeft" | "getRight") => match this? {
            Object::Pair(first, second) => {
                Some(if matches!(name, "getFirst" | "getKey" | "getLeft") { first } else { second })
            }
            _ => None,
        },
        ("RandomSource", _) => {
            let this = this?;
            let mut owned;
            let random = match &this {
                // SAFETY: as for `startHouseTower`, the layout's random while it runs.
                Object::Random(random) => unsafe { &mut **random },
                Object::OwnedRandom(random) => {
                    owned = random.borrow_mut();
                    &mut *owned
                }
                _ => return None,
            };
            // Vanilla's `RandomSource`; an argument that throws there is left unserved.
            let answer = match (name, arguments.len()) {
                ("nextInt", 0) => Some(i64::from(random.next_i32())),
                ("nextInt", 1) => {
                    let bound = arguments[0] as i32;
                    (bound > 0).then(|| i64::from(random.next_bounded_i32(bound)))
                }
                // `nextInt(origin, bound)`: `origin + nextInt(bound - origin)`.
                ("nextInt", _) => {
                    let (origin, bound) = (arguments[0] as i32, arguments[1] as i32);
                    (origin < bound).then(|| i64::from(origin + random.next_bounded_i32(bound - origin)))
                }
                ("nextIntBetweenInclusive", _) => {
                    let (min, max) = (arguments[0] as i32, arguments[1] as i32);
                    Some(i64::from(random.next_bounded_i32(max - min + 1) + min))
                }
                ("nextLong", _) => Some(random.next_i64()),
                ("nextFloat", _) => Some(i64::from(random.next_f32().to_bits())),
                ("nextDouble", _) => Some(random.next_f64().to_bits() as i64),
                ("nextGaussian", _) => Some(random.next_gaussian().to_bits() as i64),
                ("nextBoolean", _) => Some(i64::from(random.next_bool())),
                ("triangle", 2) => {
                    let spread = random.next_f64() - random.next_f64();
                    let [mode, deviation] = [arguments[0], arguments[1]].map(|word| f64::from_bits(word as u64));
                    Some((mode + deviation * spread).to_bits() as i64)
                }
                ("instanceof", _) => Some(1),
                _ => None,
            };
            if super::TRACE_RANDOM.with(std::cell::Cell::get) {
                let shown = match (name, answer) {
                    ("nextFloat", Some(bits)) => format!("{}", f32::from_bits(bits as u32)),
                    ("nextDouble" | "nextGaussian", Some(bits)) => format!("{}", f64::from_bits(bits as u64)),
                    (_, Some(value)) => format!("{value}"),
                    _ => "refused".to_owned(),
                };
                let shown_arguments: Vec<String> = arguments.iter().map(|a| (*a as i32).to_string()).collect();
                eprintln!("RTRACE {name} {} -> {shown}", shown_arguments.join(" "));
            }
            answer
        }
        _ => return None,
    };
    Some(answer)
}
