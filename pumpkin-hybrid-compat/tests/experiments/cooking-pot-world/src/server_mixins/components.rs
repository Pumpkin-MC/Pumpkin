//! Data component types a code mod defines, as XP Tome's: `DataComponentType.builder()` with
//! the vanilla codecs it uses, and `Registry.register` on `BuiltInRegistries.DATA_COMPONENT_TYPE`,
//! which gives the type a mod slot of Pumpkin's `DataComponent` (see `mod_component`).

use super::{MODULE, Object, add, argument, constant, together};
use pumpkin_data::{
    data_component::DataComponent,
    mod_component::{ModCodec, ModValue, VALIDATOR, register},
};
use pumpkin_hybrid_compat::aot::general_runtime::{double, integer, read_string};
use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

/// A persistent codec: an `int` with its lower bound, a `double` or `Unit`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Codec {
    Int(i32),
    Double,
    Unit,
    /// A codec the model does not read (a record's, an inert one): the type is the mod's,
    /// not persisted by the server.
    Opaque,
}

/// A stream codec: `VAR_INT`, `DOUBLE`, `StreamCodec.unit`, a mod's `(encoder, decoder)`, or
/// an opaque composite/collection codec.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Stream {
    VarInt,
    Double,
    Unit,
    Mod(i64, i64),
    Opaque,
}

/// A component type being built, then built: its codecs and, once registered, its slot.
#[derive(Default, Clone, Copy)]
struct Type {
    persistent: Option<Codec>,
    /// The mod's validator of the persistent codec, a lambda of the module.
    validator: Option<i64>,
    stream: Option<Stream>,
    slot: Option<DataComponent>,
}

static TYPES: Mutex<Vec<Type>> = Mutex::new(Vec::new());

/// The validators of the registered mod components, by slot index; the module runs one call
/// at a time, wherever the values are decoded.
static VALIDATORS: Mutex<Option<HashMap<usize, i64>>> = Mutex::new(None);

/// Runs a component's validator on a decoded value, as `Codec.validate` does: the value is
/// refused when the mod's function returns an error `DataResult`.
fn validate(index: usize, value: ModValue) -> bool {
    let validators = VALIDATORS.lock().unwrap_or_else(PoisonError::into_inner);
    let (Some(module), Some(&validator)) = (
        MODULE.get(),
        validators.as_ref().and_then(|v| v.get(&index)),
    ) else {
        return true;
    };
    together(|| {
        let argument_word = match value {
            ModValue::Int(n) => integer(n),
            ModValue::Double(d) => double(d)?,
            ModValue::Unit => constant(Object::UnitValue, |known| {
                matches!(known, Object::UnitValue)
            }),
        };
        match module.run_lambda(validator, &[argument_word])? {
            Ok((0, result)) => match argument(result)? {
                Object::DataResult(success) => Some(success),
                _ => None,
            },
            _ => None,
        }
    })
    // A validator the server cannot run leaves the value as it was read.
    .unwrap_or(true)
}

fn with<R>(index: usize, f: impl FnOnce(&mut Type) -> R) -> Option<R> {
    TYPES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_mut(index)
        .map(f)
}

/// The slot of a registered component type the mod holds.
pub(super) fn slot(object: &Object) -> Option<DataComponent> {
    match object {
        Object::ComponentType(index) => with(*index, |t| t.slot)?,
        _ => None,
    }
}

/// Whether the mod's component type has a codec the server does not store.
pub(super) fn unstored(object: Option<&Object>) -> bool {
    matches!(object, Some(Object::ComponentType(index))
        if with(*index, |t| t.persistent == Some(Codec::Opaque)).unwrap_or(false))
}

fn codec(codec: Codec) -> i64 {
    constant(
        Object::Codec(codec),
        |known| matches!(known, Object::Codec(other) if *other == codec),
    )
}

fn stream(stream: Stream) -> i64 {
    constant(
        Object::StreamCodec(stream),
        |known| matches!(known, Object::StreamCodec(other) if *other == stream),
    )
}

/// The server's side of the component calls; `None` when the slot is not one of them.
pub(super) fn serve(
    class: &str,
    name: &str,
    this: Option<Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    let answer = match (class, name) {
        ("DataComponentType", "builder") => {
            let mut types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
            types.push(Type::default());
            let index = types.len() - 1;
            drop(types);
            Some(add(Object::ComponentBuilder(index)))
        }
        ("DataComponentType$Builder", _) => (|| {
            let Some(Object::ComponentBuilder(index)) = this.clone() else {
                return None;
            };
            match (name, argument(arguments.first().copied().unwrap_or(0))) {
                ("persistent", Some(Object::Codec(codec))) => {
                    with(index, |t| t.persistent = Some(codec))?;
                }
                ("persistent", Some(Object::ValidatedCodec(codec, validator))) => {
                    with(index, |t| {
                        t.persistent = Some(codec);
                        t.validator = Some(validator);
                    })?;
                }
                ("networkSynchronized", Some(Object::StreamCodec(stream))) => {
                    with(index, |t| t.stream = Some(stream))?;
                }
                // shortcut: a component type of another codec stays the mod's: its values live
                // on the mod's objects and the server does not save or send them; model the
                // codec when a mod's component must persist.
                ("persistent", Some(_)) => {
                    with(index, |t| t.persistent = Some(Codec::Opaque))?;
                }
                ("networkSynchronized", Some(_)) => {}
                // The cache only saves encoding work.
                ("cacheEncoding", _) => {}
                ("build", _) => return Some(add(Object::ComponentType(index))),
                _ => return None,
            }
            Some(add(Object::ComponentBuilder(index)))
        })(),
        ("ExtraCodecs", "static.NON_NEGATIVE_INT") => Some(codec(Codec::Int(0))),
        ("ExtraCodecs", "static.POSITIVE_INT") => Some(codec(Codec::Int(1))),
        ("Codec", "static.DOUBLE") => Some(codec(Codec::Double)),
        // `Codec.DOUBLE` is a `PrimitiveCodec`; the validator runs on each decoded value.
        ("Codec" | "PrimitiveCodec", "validate") => match this? {
            Object::Codec(codec) => Some(add(Object::ValidatedCodec(codec, arguments[0]))),
            _ => None,
        },
        ("DataResult", "success") => Some(add(Object::DataResult(true))),
        ("DataResult", "error") => Some(add(Object::DataResult(false))),
        ("Unit", "static.CODEC") => Some(codec(Codec::Unit)),
        ("Unit", "static.INSTANCE") => Some(constant(Object::UnitValue, |known| {
            matches!(known, Object::UnitValue)
        })),
        ("ByteBufCodecs", "static.VAR_INT") => Some(stream(Stream::VarInt)),
        ("ByteBufCodecs", "static.DOUBLE") => Some(stream(Stream::Double)),
        (
            "ByteBufCodecs",
            "static.BOOL"
            | "static.INT"
            | "collection"
            | "fromCodec"
            | "fromCodecWithRegistries",
        )
        | ("Identifier", "static.STREAM_CODEC")
        | ("StreamCodec", "composite" | "dispatch") => Some(stream(Stream::Opaque)),
        ("StreamCodec", "unit") => Some(stream(Stream::Unit)),
        ("StreamCodec", "of" | "ofMember") if arguments.len() == 2 => {
            pumpkin_hybrid_compat::aot::general_runtime::retain();
            Some(add(Object::StreamCodec(Stream::Mod(arguments[0], arguments[1]))))
        }
        ("StreamCodec", "instanceof") => {
            Some(i64::from(matches!(this, Some(Object::StreamCodec(_)))))
        }
        ("BuiltInRegistries", "static.DATA_COMPONENT_TYPE") => Some(constant(
            Object::BuiltInRegistry("minecraft:data_component_type"),
            |known| {
                matches!(
                    known,
                    Object::BuiltInRegistry("minecraft:data_component_type")
                )
            },
        )),
        ("Identifier", "fromNamespaceAndPath") => (|| {
            let (namespace, path) = (read_string(arguments[0])?, read_string(arguments[1])?);
            Some(add(Object::Identifier(format!("{namespace}:{path}"))))
        })(),
        // `Identifier.parse` / `tryParse` / `tryBuild`: `minecraft` without a namespace;
        // `parse` refuses invalid ids while `try*` returns `null` (0) as vanilla does.
        ("Identifier", "parse" | "tryParse" | "tryBuild") => (|| {
            let valid = |s: &str, extra: &str| {
                s.chars().all(|c| {
                    c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || "_.-".contains(c)
                        || extra.contains(c)
                })
            };
            let parsed = if arguments.len() == 2 {
                let (ns, path) = (read_string(arguments[0])?, read_string(arguments[1])?);
                (valid(&ns, "") && valid(&path, "/"))
                    .then(|| add(Object::Identifier(format!("{ns}:{path}"))))
            } else {
                let text = read_string(arguments[0])?;
                let (ns, path) = text.split_once(':').unwrap_or(("minecraft", &text));
                (valid(ns, "") && valid(path, "/"))
                    .then(|| add(Object::Identifier(format!("{ns}:{path}"))))
            };
            if name == "parse" { parsed } else { parsed.or(Some(0)) }
        })(),
        ("Identifier", "read") => (|| {
            let valid = |s: &str, extra: &str| {
                s.chars().all(|c| {
                    c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || "_.-".contains(c)
                        || extra.contains(c)
                })
            };
            let text = read_string(arguments[0])?;
            let (ns, path) = text.split_once(':').unwrap_or(("minecraft", &text));
            let parsed = (valid(ns, "") && valid(path, "/"))
                .then(|| Box::new(Object::Identifier(format!("{ns}:{path}"))));
            Some(add(Object::ModDataResult(parsed)))
        })(),
        // `Registry.register(registry, id, value)`: a component type takes its slot.
        ("Registry", "register") if arguments.len() == 3 => (|| {
            let (
                Some(Object::BuiltInRegistry("minecraft:data_component_type")),
                Some(Object::Identifier(id)),
                Some(Object::ComponentType(index)),
            ) = (
                argument(arguments[0]),
                argument(arguments[1]),
                argument(arguments[2]),
            )
            else {
                return None;
            };
            let built = with(index, |t| *t)?;
            if built.persistent == Some(Codec::Opaque) {
                return Some(arguments[2]);
            }
            let kind = match (built.persistent, built.stream) {
                (Some(Codec::Int(min)), _) => ModCodec::Int { min },
                (Some(Codec::Double), _) | (None, Some(Stream::Double)) => ModCodec::Double,
                (Some(Codec::Unit), _) | (None, Some(Stream::Unit)) => ModCodec::Unit,
                (None, Some(Stream::VarInt)) => ModCodec::Int { min: i32::MIN },
                (None, None)
                | (None, Some(Stream::Mod(..) | Stream::Opaque))
                | (Some(Codec::Opaque), _) => return None,
            };
            let slot = register(
                &id,
                built.persistent.is_some(),
                kind,
                built.validator.is_some(),
            )?;
            with(index, |t| t.slot = Some(slot))?;
            if let (Some(validator), Some(at)) = (built.validator, slot.mod_index()) {
                pumpkin_hybrid_compat::aot::general_runtime::retain();
                VALIDATORS
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert_with(HashMap::new)
                    .insert(at, validator);
                let _ = VALIDATOR.set(Box::new(validate));
            }
            Some(arguments[2])
        })(),
        _ => return None,
    };
    Some(answer)
}
