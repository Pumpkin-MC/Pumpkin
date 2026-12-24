//! NBT as Minecraft 1.21.1's classes read and write it, and the server's side of the codecs of
//! its own objects (`pumpkin.codecs`): what an `ItemStack`, a component or a predicate is as data.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use pumpkin_data::{item::Item, item_stack::ItemStack};
use pumpkin_hybrid_compat::aot::general_runtime::{
    byte_array, int_array, long_array, object_array, read_array, read_byte_array, read_int_array, read_string, string,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::serializer::NbtWriteHelperJava;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::{VarInt, ser::NetworkWriteExt};
use pumpkin_util::{text::TextComponent, version::JavaMinecraftVersion};

use super::engine_hooks::{compound, object_of, tag_of};
use super::items::ItemPredicateSpec;
use super::{Object, add, argument, constant, warn};

/// The name and id of each tag's class.
const TAGS: [(&str, u8); 13] = [
    ("EndTag", 0),
    ("ByteTag", 1),
    ("ShortTag", 2),
    ("IntTag", 3),
    ("LongTag", 4),
    ("FloatTag", 5),
    ("DoubleTag", 6),
    ("ByteArrayTag", 7),
    ("StringTag", 8),
    ("ListTag", 9),
    ("CompoundTag", 10),
    ("IntArrayTag", 11),
    ("LongArrayTag", 12),
];

/// A number tag's value, as the widest types hold it.
fn number(tag: &NbtTag) -> Option<(i64, f64)> {
    Some(match tag {
        NbtTag::Byte(value) => (i64::from(*value), f64::from(*value)),
        NbtTag::Short(value) => (i64::from(*value), f64::from(*value)),
        NbtTag::Int(value) => (i64::from(*value), f64::from(*value)),
        NbtTag::Long(value) => (*value, *value as f64),
        // `FloatTag` and `DoubleTag` floor to their integers.
        NbtTag::Float(value) => (value.floor() as i64, f64::from(*value)),
        NbtTag::Double(value) => (value.floor() as i64, *value),
        _ => return None,
    })
}

/// A number as a Java type's word, by its descriptor.
fn number_word(tag: &NbtTag, java: &str) -> Option<i64> {
    let (whole, real) = number(tag)?;
    Some(match java {
        "B" => i64::from(whole as i8),
        "S" => i64::from(whole as i16),
        "I" => i64::from(whole as i32),
        "J" => whole,
        "F" => i64::from((real as f32).to_bits()),
        "D" => real.to_bits() as i64,
        "Z" => i64::from(whole as i8 != 0),
        _ => return None,
    })
}

/// A word of a Java type as its tag.
fn tag_from_word(java: &str, word: i64) -> Option<NbtTag> {
    Some(match java {
        "Z" => NbtTag::Byte(i8::from(word != 0)),
        "B" => NbtTag::Byte(word as i8),
        "S" => NbtTag::Short(word as i16),
        "I" => NbtTag::Int(word as i32),
        "J" => NbtTag::Long(word),
        "F" => NbtTag::Float(f32::from_bits(word as u32)),
        "D" => NbtTag::Double(f64::from_bits(word as u64)),
        "Ljava/lang/String;" => NbtTag::String(read_string(word)?.into()),
        "[B" => NbtTag::ByteArray(read_byte_array(word)?.into_iter().map(|byte| byte as i8).collect()),
        "[I" => NbtTag::IntArray(read_int_array(word)?),
        "[J" => NbtTag::LongArray(read_array(word)?),
        _ => return None,
    })
}

/// Vanilla `Tag.getAsString` of a number or a string.
// shortcut: other tags have their SNBT, which no mod's data reads yet.
fn text(tag: &NbtTag) -> Option<String> {
    Some(match tag {
        NbtTag::String(value) => value.to_string(),
        NbtTag::Byte(value) => value.to_string(),
        NbtTag::Short(value) => value.to_string(),
        NbtTag::Int(value) => value.to_string(),
        NbtTag::Long(value) => value.to_string(),
        _ => return None,
    })
}

pub(super) fn new_compound(tag: NbtCompound) -> i64 {
    add(Object::Compound(Rc::new(RefCell::new(tag))))
}

thread_local! {
    /// How many bytes the last `HostCodecs.fromBytes` read.
    static READ: Cell<i64> = const { Cell::new(-1) };
}

pub(super) fn serve(
    (class, name, descriptor): (&str, &str, &str),
    this: Option<&Object>,
    arguments: &[i64],
) -> Option<Option<i64>> {
    if class == "HostCodecs" {
        return Some(codec(name, arguments));
    }
    let returned = descriptor.rsplit_once(')').map_or("", |(_, returned)| returned);
    let parameters = descriptor.strip_prefix('(').and_then(|rest| rest.split_once(')')).map_or("", |(all, _)| all);
    let answer = match (class, name) {
        ("CompoundTag", _) => compound_tag(name, parameters, returned, this, arguments)?,
        ("EndTag", "static.INSTANCE") => {
            constant(Object::Nbt(NbtTag::End), |known| matches!(known, Object::Nbt(NbtTag::End)))
        }
        ("NbtAccounter", "create" | "unlimitedHeap") => add(Object::Inert),
        ("Tag", "instanceof") => {
            let nbt = matches!(
                this,
                Some(Object::Compound(_) | Object::ListTag(_) | Object::LongArray(_) | Object::Nbt(_))
            );
            nbt.into()
        }
        ("NumericTag", "instanceof") => {
            matches!(this, Some(Object::Nbt(tag)) if number(tag).is_some()).into()
        }
        ("CollectionTag", "instanceof") => matches!(
            this,
            Some(
                Object::ListTag(_)
                    | Object::LongArray(_)
                    | Object::Nbt(NbtTag::ByteArray(_) | NbtTag::IntArray(_))
            )
        )
        .into(),
        (tag, "instanceof") => {
            let id = TAGS.iter().find(|(known, _)| *known == tag)?.1;
            match this {
                Some(Object::Nbt(tag)) => tag.get_type_id() == id,
                Some(Object::LongArray(_)) => id == 12,
                Some(Object::ListTag(_)) => id == 9,
                _ => false,
            }
            .into()
        }
        (tag, "valueOf") if TAGS.iter().any(|(known, _)| *known == tag) => {
            object_of(&tag_from_word(parameters, arguments[0])?)?
        }
        ("ByteArrayTag" | "IntArrayTag" | "LongArrayTag", "<init>") if parameters.starts_with('[') => {
            object_of(&tag_from_word(parameters, arguments[0])?)?
        }
        ("IntArrayTag", "getAsIntArray") => match this? {
            Object::Nbt(NbtTag::IntArray(values)) => int_array(values),
            _ => return None,
        },
        ("ByteArrayTag", "getAsByteArray") => match this? {
            Object::Nbt(NbtTag::ByteArray(values)) => {
                byte_array(&values.iter().map(|value| *value as u8).collect::<Vec<_>>())
            }
            _ => return None,
        },
        (_, "getId") => match this? {
            Object::Nbt(tag) => tag.get_type_id().into(),
            Object::Compound(_) => 10,
            Object::ListTag(_) => 9,
            Object::LongArray(_) => 12,
            _ => return None,
        },
        (_, "getAsString") => match this? {
            Object::Nbt(tag) => string(&text(tag)?),
            _ => return None,
        },
        (
            _,
            "getAsByte" | "getAsShort" | "getAsInt" | "getAsLong" | "getAsFloat" | "getAsDouble" | "byteValue" | "shortValue"
            | "intValue" | "longValue" | "floatValue" | "doubleValue",
        ) => match this? {
            Object::Nbt(tag) => number_word(tag, returned)?,
            _ => return None,
        },
        (_, "copy") => match this? {
            Object::Nbt(tag) => object_of(tag)?,
            Object::ListTag(list) => object_of(&NbtTag::List(list.borrow().clone()))?,
            _ => return None,
        },
        ("ListTag" | "CollectionTag", _) => list_tag(name, this?, arguments)?,
        _ => return None,
    };
    Some(Some(answer))
}

fn compound_tag(name: &str, parameters: &str, returned: &str, this: Option<&Object>, arguments: &[i64]) -> Option<i64> {
    let key = || read_string(*arguments.first()?);
    // What `key` holds, as `CompoundTag.getX` reads it: nothing of another type.
    let child = || {
        let key = key()?;
        compound(this?, |tag| tag.child_tags.get(key.as_str()).cloned())
    };
    Some(match name {
        "contains" if parameters.ends_with('I') => {
            let wanted = arguments[1] as i32;
            match child()? {
                Some(tag) => i32::from(tag.get_type_id()) == wanted || wanted == 99 && number(&tag).is_some(),
                None => false,
            }
            .into()
        }
        // Versions since 1.21.5 answer an `Optional`, which other models serve.
        "getByte" | "getShort" | "getInt" | "getLong" | "getFloat" | "getDouble" | "getBoolean"
            if returned.len() == 1 =>
        {
            child()?.and_then(|tag| number_word(&tag, returned)).unwrap_or(0)
        }
        "getString" if returned == "Ljava/lang/String;" => match child()? {
            Some(NbtTag::String(text)) => string(&text),
            _ => string(""),
        },
        "getCompound" if returned == "Lnet/minecraft/nbt/CompoundTag;" => compound_or_empty(child()?),
        "getList" if returned == "Lnet/minecraft/nbt/ListTag;" => {
            let list = match child()? {
                Some(NbtTag::List(list)) => list,
                _ => Vec::new(),
            };
            let wanted = arguments[1] as i32;
            let kept = list.first().is_some_and(|first| i32::from(first.get_type_id()) == wanted);
            object_of(&NbtTag::List(if kept { list } else { Vec::new() }))?
        }
        "getIntArray" if returned == "[I" => match child()? {
            Some(NbtTag::IntArray(values)) => int_array(&values),
            _ => int_array(&[]),
        },
        "getLongArray" if returned == "[J" => match child()? {
            Some(NbtTag::LongArray(values)) => long_array(&values),
            _ => long_array(&[]),
        },
        "getByteArray" if returned == "[B" => match child()? {
            Some(NbtTag::ByteArray(values)) => {
                byte_array(&values.iter().map(|value| *value as u8).collect::<Vec<_>>())
            }
            _ => byte_array(&[]),
        },
        "get" => match child()? {
            Some(tag) => object_of(&tag)?,
            None => 0,
        },
        "remove" => {
            let key = key()?;
            compound(this?, |tag| tag.child_tags.remove(key.as_str()))?;
            0
        }
        "size" => compound(this?, |tag| tag.child_tags.len())? as i64,
        "copy" | "shallowCopy" => new_compound(compound(this?, |tag| tag.clone())?),
        "merge" => {
            let NbtTag::Compound(other) = tag_of(arguments[0])? else { return None };
            compound(this?, |tag| tag.merge(&other))?;
            add(this?.clone())
        }
        // `putX(key, value)`, by the value's type.
        _ if name.starts_with("put") && name != "put" => {
            let value = tag_from_word(parameters.strip_prefix("Ljava/lang/String;")?, arguments[1])?;
            let key = key()?;
            compound(this?, |tag| tag.child_tags.insert(key.into(), value))?;
            0
        }
        _ => return None,
    })
}

fn compound_or_empty(tag: Option<NbtTag>) -> i64 {
    new_compound(match tag {
        Some(NbtTag::Compound(tag)) => tag,
        _ => NbtCompound::new(),
    })
}

fn list_tag(name: &str, this: &Object, arguments: &[i64]) -> Option<i64> {
    let Object::ListTag(list) = this else {
        // The tag arrays, as the lists of their numbers.
        let elements: Vec<NbtTag> = match this {
            Object::Nbt(NbtTag::IntArray(values)) => values.iter().map(|value| NbtTag::Int(*value)).collect(),
            Object::Nbt(NbtTag::ByteArray(values)) => values.iter().map(|value| NbtTag::Byte(*value)).collect(),
            Object::LongArray(values) => values.iter().map(|value| NbtTag::Long(*value)).collect(),
            _ => return None,
        };
        return match name {
            "isEmpty" => Some(elements.is_empty().into()),
            "size" => Some(elements.len() as i64),
            "stream" => Some(object_array(&elements.iter().map(object_of).collect::<Option<Vec<_>>>()?)),
            _ => None,
        };
    };
    let list = list.borrow();
    // An element by its index, and Java's default for another type or past the end.
    let at = || list.get(usize::try_from(arguments[0] as i32).ok()?);
    let number_at = |kind: u8, java: &str| at().filter(|tag| tag.get_type_id() == kind).and_then(|tag| number_word(tag, java)).unwrap_or(0);
    Some(match name {
        "getShort" => number_at(2, "S"),
        "getInt" => number_at(3, "I"),
        "getFloat" => number_at(5, "F"),
        "getDouble" => number_at(6, "D"),
        "getCompound" => compound_or_empty(at().cloned()),
        "getList" => match at() {
            Some(tag @ NbtTag::List(_)) => object_of(tag)?,
            _ => object_of(&NbtTag::List(Vec::new()))?,
        },
        "getIntArray" => match at() {
            Some(NbtTag::IntArray(values)) => int_array(values),
            _ => int_array(&[]),
        },
        "getLongArray" => match at() {
            Some(NbtTag::LongArray(values)) => long_array(values),
            _ => long_array(&[]),
        },
        // shortcut: another type is refused, not its SNBT, until a mod reads one so.
        "getString" => match at() {
            Some(NbtTag::String(text)) => string(text),
            None => string(""),
            Some(_) => return None,
        },
        "getElementType" => list.first().map_or(0, NbtTag::get_type_id).into(),
        "isEmpty" => list.is_empty().into(),
        // shortcut: past the end is refused, not Java's `IndexOutOfBoundsException`.
        "get" => object_of(list.get(usize::try_from(arguments[0] as i32).ok()?)?)?,
        "contains" => {
            let wanted = tag_of(arguments[0])?;
            list.contains(&wanted).into()
        }
        "stream" => object_array(&list.iter().map(object_of).collect::<Option<Vec<_>>>()?),
        _ => return None,
    })
}

/// `pumpkin.library.HostCodecs`.
fn codec(name: &str, arguments: &[i64]) -> Option<i64> {
    Some(match name {
        "clearList" => {
            pumpkin_hybrid_compat::aot::general_runtime::clear_list(arguments[0])?;
            0
        }
        "keys" => {
            let mut keys: Vec<String> =
                compound(&argument(arguments[0])?, |tag| tag.child_tags.keys().map(ToString::to_string).collect())?;
            keys.sort_unstable();
            object_array(&keys.iter().map(|key| string(key)).collect::<Vec<_>>())
        }
        "decode" => {
            let kind = read_string(arguments[0])?;
            decode(&kind, &tag_of(arguments[1])?).map_or(0, add)
        }
        "encode" => {
            let kind = read_string(arguments[0])?;
            argument(arguments[1])
                .and_then(|value| encode(&kind, &value))
                .map_or(Some(0), |tag| object_of(&tag))?
        }
        "toBytes" => {
            let kind = read_string(arguments[0])?;
            match kind.as_str() {
                // Network NBT: the tag's id and its data, with no name.
                "nbt" => {
                    let tag = if arguments[1] == 0 { NbtTag::End } else { tag_of(arguments[1])? };
                    let mut bytes = vec![tag.get_type_id()];
                    if !matches!(tag, NbtTag::End) {
                        tag.serialize_data(&mut NbtWriteHelperJava::new(&mut bytes)).ok()?;
                    }
                    byte_array(&bytes)
                }
                _ => match argument(arguments[1]).and_then(|value| to_bytes(&kind, &value)) {
                    Some(bytes) => byte_array(&bytes),
                    None => {
                        unserved(&kind);
                        0
                    }
                },
            }
        }
        "fromBytes" => {
            let kind = read_string(arguments[0])?;
            let bytes = read_byte_array(arguments[1])?;
            READ.set(-1);
            match kind.as_str() {
                "nbt" if bytes.first() == Some(&0) => {
                    READ.set(1);
                    0
                }
                "nbt" => {
                    let mut cursor = std::io::Cursor::new(bytes.as_slice());
                    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
                    let read = NbtTag::deserialize(&mut reader).ok();
                    match read {
                        Some(tag) => {
                            READ.set(cursor.position() as i64);
                            object_of(&tag)?
                        }
                        None => 0,
                    }
                }
                "ComponentSerialization.STREAM_CODEC"
                | "ComponentSerialization.TRUSTED_STREAM_CODEC"
                | "ComponentSerialization.TRUSTED_CONTEXT_FREE_STREAM_CODEC" => match super::texts::from_bytes(&bytes) {
                    Some((text, read)) => {
                        READ.set(read as i64);
                        add(text)
                    }
                    None => 0,
                },
                "ItemStack.STREAM_CODEC" | "ItemStack.OPTIONAL_STREAM_CODEC" => {
                    let mut rest = bytes.as_slice();
                    let read = pumpkin_java_multiversion::translate::inventory::read_item_for_version(&mut rest, super::texts::version());
                    match read {
                        // Only the optional one takes an empty stack.
                        Some(stack) if kind.contains("OPTIONAL") || !stack.is_empty() => {
                            READ.set((bytes.len() - rest.len()) as i64);
                            add(Object::Stack(Rc::new(RefCell::new(stack))))
                        }
                        _ => 0,
                    }
                }
                _ => {
                    unserved(&kind);
                    0
                }
            }
        }
        "bytesRead" => READ.get(),
        _ => return None,
    })
}

/// A server object on the wire, as this instance's version writes it.
fn to_bytes(kind: &str, value: &Object) -> Option<Vec<u8>> {
    use pumpkin_java_multiversion::translate::item::write_item_for_version;
    let version = super::texts::version();
    let mut bytes = Vec::new();
    match (kind, value) {
        (
            "ComponentSerialization.STREAM_CODEC"
            | "ComponentSerialization.TRUSTED_STREAM_CODEC"
            | "ComponentSerialization.TRUSTED_CONTEXT_FREE_STREAM_CODEC",
            Object::Text(text),
        ) => bytes = super::texts::to_bytes(&text.borrow()),
        ("ItemStack.STREAM_CODEC" | "ItemStack.OPTIONAL_STREAM_CODEC", stack) => {
            super::items::with_stack(stack, |stack| write_item_for_version(stack, version, &mut bytes))?.ok()?;
        }
        // 1.21.1's: the stacks it takes.
        ("Ingredient.CONTENTS_STREAM_CODEC", Object::Ingredient(spec)) if version <= JavaMinecraftVersion::V_1_21 => {
            let items = super::items::set_items(spec);
            bytes.write_var_int(&VarInt(items.len() as i32)).ok()?;
            for id in items {
                write_item_for_version(&ItemStack::new(1, Item::from_id(id)?), version, &mut bytes).ok()?;
            }
        }
        _ => return None,
    }
    Some(bytes)
}

/// A codec of a server object with no data here: its error is the mod's, and the log names it.
fn unserved(kind: &str) {
    static REPORTED: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    let mut reported = REPORTED.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !reported.iter().any(|known| known == kind) {
        warn(&format!("Mixins del servidor: sin servir el codec {kind}"));
        reported.push(kind.to_owned());
    }
}

/// The items a holder set's data names: an id, a tag (`#…`) or a list of ids.
fn item_set(tag: &NbtTag) -> Option<ItemPredicateSpec> {
    let mut spec = ItemPredicateSpec::default();
    let mut one = |tag: &NbtTag| {
        let name = tag.extract_string()?;
        match name.strip_prefix('#') {
            Some(tag) => spec.tags.push(super::items::normalize_id(tag)),
            None => spec.items.push(super::items::normalize_id(name)),
        }
        Some(())
    };
    match tag {
        NbtTag::List(list) => list.iter().try_for_each(&mut one)?,
        tag => one(tag)?,
    }
    Some(spec)
}

/// 1.21.1's ingredient: `{"item": id}`, `{"tag": id}` or a list of those.
fn ingredient(tag: &NbtTag) -> Option<ItemPredicateSpec> {
    let mut spec = ItemPredicateSpec::default();
    let mut one = |tag: &NbtTag| {
        let value = tag.extract_compound()?;
        match value.get_string("item") {
            Some(item) => {
                let item = super::items::normalize_id(item);
                Item::from_registry_key(&item)?;
                spec.items.push(item);
            }
            None => spec.tags.push(super::items::normalize_id(value.get_string("tag")?)),
        }
        Some(())
    };
    match tag {
        NbtTag::List(list) => list.iter().try_for_each(&mut one)?,
        tag => one(tag)?,
    }
    Some(spec)
}

/// A stack as 1.21.1 writes it, in the server's form: its model's number and what its food
/// leaves are elsewhere since 1.21.2.
// shortcut: a food's `eat_seconds` and `effects` are dropped; give them to `consumable` when a
// mod's data has them.
fn current_stack(stack: &NbtCompound) -> NbtCompound {
    let mut stack = stack.clone();
    let Some(NbtTag::Compound(components)) = stack.child_tags.get_mut("components") else { return stack };
    if let Some(model) = components.get_numeric_int("minecraft:custom_model_data") {
        let mut data = NbtCompound::new();
        data.put("floats", NbtTag::List(vec![NbtTag::Float(model as f32)]));
        components.put("minecraft:custom_model_data", NbtTag::Compound(data));
    }
    if let Some(NbtTag::Compound(food)) = components.child_tags.get_mut("minecraft:food") {
        // JSON's `0` is no float.
        if let (Some(nutrition), Some(saturation)) = (food.get_numeric_int("nutrition"), food.get_numeric_float("saturation")) {
            food.put_int("nutrition", nutrition);
            food.put_float("saturation", saturation);
        }
        if let Some(left) = food.child_tags.remove("using_converts_to") {
            components.put("minecraft:use_remainder", left);
        }
    }
    // JSON's numbers are of the smallest type that holds them; the server reads an int.
    if let Some(NbtTag::List(effects)) = components.child_tags.get_mut("minecraft:suspicious_stew_effects") {
        for effect in effects {
            if let NbtTag::Compound(effect) = effect
                && let Some(duration) = effect.get_numeric_int("duration")
            {
                effect.put_int("duration", duration);
            }
        }
    }
    stack
}

#[test]
fn a_stack_written_for_1_21_1_reads_back() {
    use pumpkin_java_multiversion::translate::{inventory::read_item_for_version, item::write_item_for_version};
    let version = JavaMinecraftVersion::V_1_21;
    let mut stack = ItemStack::new(3, &Item::DIAMOND);
    stack.set_custom_name("uno".to_owned());
    let mut bytes = Vec::new();
    write_item_for_version(&stack, version, &mut bytes).unwrap();
    write_item_for_version(ItemStack::EMPTY, version, &mut bytes).unwrap();
    let mut read = bytes.as_slice();
    let back = read_item_for_version(&mut read, version).unwrap();
    assert_eq!((back.item.id, back.item_count), (stack.item.id, 3));
    assert!(back.are_items_and_components_equal(&stack));
    assert!(read_item_for_version(&mut read, version).unwrap().is_empty());
    assert!(read.is_empty() && read_item_for_version(&mut read, version).is_none());
}

#[test]
fn reads_a_stack_of_1_21_1() {
    let mut left = NbtCompound::new();
    left.put("id", NbtTag::String("minecraft:bowl".into()));
    let mut food = NbtCompound::new();
    food.put("nutrition", NbtTag::Int(0));
    food.put("saturation", NbtTag::Int(0));
    food.put("using_converts_to", NbtTag::Compound(left.clone()));
    let mut components = NbtCompound::new();
    components.put("minecraft:custom_model_data", NbtTag::Int(3));
    components.put("minecraft:food", NbtTag::Compound(food));
    let mut effect = NbtCompound::new();
    effect.put("duration", NbtTag::Byte(80));
    components.put("minecraft:suspicious_stew_effects", NbtTag::List(vec![NbtTag::Compound(effect)]));
    let mut stack = NbtCompound::new();
    stack.put("id", NbtTag::String("minecraft:stick".into()));
    stack.put("components", NbtTag::Compound(components));
    let current = current_stack(&stack);
    let components = current.get_compound("components").unwrap();
    assert_eq!(components.child_tags.get("minecraft:use_remainder"), Some(&NbtTag::Compound(left)));
    assert!(components.get_compound("minecraft:food").unwrap().child_tags.get("using_converts_to").is_none());
    let Some(NbtTag::List(effects)) = components.child_tags.get("minecraft:suspicious_stew_effects") else { panic!() };
    let NbtTag::Compound(effect) = &effects[0] else { panic!() };
    assert_eq!(effect.get_int("duration"), Some(80));
    assert!(ItemStack::read_item_stack(&current).is_some());
    // What the server wrote stays.
    assert_eq!(current_stack(&current), current);
}

fn decode(kind: &str, tag: &NbtTag) -> Option<Object> {
    match (kind, tag) {
        ("ItemStack.CODEC" | "ItemStack.STRICT_CODEC", NbtTag::Compound(tag)) => {
            Some(Object::Stack(Rc::new(RefCell::new(ItemStack::read_item_stack(&current_stack(tag))?))))
        }
        ("Ingredient.CODEC" | "Ingredient.CODEC_NONEMPTY", tag) => {
            let spec = ingredient(tag)?;
            (kind == "Ingredient.CODEC" || !spec.items.is_empty() || !spec.tags.is_empty()).then(|| Object::Ingredient(spec))
        }
        ("BlockState.CODEC", NbtTag::Compound(tag)) => Some(Object::State(super::features::read_state(tag)?.as_raw())),
        // shortcut: a list given inline is not read; no feature of a mod has one.
        ("StructureProcessorType.LIST_CODEC", NbtTag::String(list)) => {
            Some(Object::FeaturePart(Rc::new(super::features::Part::Processors(list.to_string()))))
        }
        ("ComponentSerialization.CODEC", tag) => Some(super::texts::text(TextComponent::try_from_nbt(tag).ok()?)),
        // shortcut: `count`, `components` and `predicates` are not checked; serve them when a
        // mod's data has them.
        ("ItemPredicate.CODEC", NbtTag::Compound(tag)) => Some(Object::ItemPredicate(match tag.child_tags.get("items") {
            Some(items) => item_set(items)?,
            None => ItemPredicateSpec::default(),
        })),
        _ => {
            unserved(kind);
            None
        }
    }
}

fn encode(kind: &str, value: &Object) -> Option<NbtTag> {
    match (kind, value) {
        ("ItemStack.CODEC" | "ItemStack.STRICT_CODEC", value) => {
            super::items::with_stack(value, ItemStack::to_nbt)?.map(NbtTag::Compound)
        }
        ("ComponentSerialization.CODEC", Object::Text(text)) => Some(super::texts::to_nbt(&text.borrow())),
        ("ItemPredicate.CODEC", Object::ItemPredicate(spec)) => {
            let mut tag = NbtCompound::new();
            let named = spec.items.iter().cloned().chain(spec.tags.iter().map(|tag| format!("#{tag}")));
            let mut named: Vec<NbtTag> = named.map(|name| NbtTag::String(name.into())).collect();
            match named.len() {
                0 => {}
                1 => tag.put("items", named.remove(0)),
                _ => tag.put_list("items", named),
            }
            Some(NbtTag::Compound(tag))
        }
        _ => {
            unserved(kind);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn a_list_gives_numbers_of_its_type_and_zero_otherwise() {
        let list = Object::ListTag(Rc::new(RefCell::new(vec![NbtTag::Double(1.5), NbtTag::Float(2.5), NbtTag::Int(7)])));
        assert_eq!(list_tag("getDouble", &list, &[0]), Some(1.5f64.to_bits() as i64));
        assert_eq!(list_tag("getFloat", &list, &[1]), Some(2.5f32.to_bits().into()));
        assert_eq!(list_tag("getInt", &list, &[2]), Some(7));
        assert_eq!(list_tag("getDouble", &list, &[1]), Some(0));
        assert_eq!(list_tag("getInt", &list, &[3]), Some(0));
        assert_eq!(list_tag("getInt", &list, &[-1]), Some(0));
    }
}
