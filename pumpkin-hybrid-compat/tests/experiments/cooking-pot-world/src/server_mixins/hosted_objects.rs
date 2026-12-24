//! Objects of a mod's classes that extend a server class no model serves (a feature, a particle
//! type, a menu type): the server makes them for their compiled constructors, keeps their
//! fields, and answers their type tests from the class and the server's hierarchy.

use super::{Object, add};
use pumpkin_hybrid_compat::aot::general_runtime::{read_string, retain, retain_word};
use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

struct Hosted {
    class: String,
    fields: HashMap<String, i64>,
}

static HOSTED: Mutex<Vec<Hosted>> = Mutex::new(Vec::new());

/// Custom entity data serializers (`EntityDataSerializers.registerSerializer`), in order: the
/// module's words, which the entity sync numbers after vanilla's.
static SERIALIZERS: Mutex<Vec<i64>> = Mutex::new(Vec::new());

pub(super) fn serve((full, _class, name, descriptor): (&str, &str, &str, &str), this: Option<Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let index = || match this {
        Some(Object::Hosted(index)) => Some(index),
        _ => None,
    };
    let answer = match name {
        // Last of the constructors: a class no other model makes (see `items` and `deferred`).
        "pumpkin$new" if descriptor.starts_with("()L") => {
            retain();
            let mut hosted = HOSTED.lock().unwrap_or_else(PoisonError::into_inner);
            hosted.push(Hosted { class: full.to_owned(), fields: HashMap::new() });
            Some(add(Object::Hosted(hosted.len() - 1)))
        }
        "<init>"
            if descriptor == format!("()L{full};")
                && super::MODULE.get().is_some_and(|module| module.is_hosted(full)) =>
        {
            retain();
            let mut hosted = HOSTED.lock().unwrap_or_else(PoisonError::into_inner);
            hosted.push(Hosted { class: full.to_owned(), fields: HashMap::new() });
            Some(add(Object::Hosted(hosted.len() - 1)))
        }
        field if field.starts_with("get.") && index().is_some() => {
            let hosted = HOSTED.lock().unwrap_or_else(PoisonError::into_inner);
            Some(hosted.get(index()?)?.fields.get(&field[4..]).copied().unwrap_or(0))
        }
        field if field.starts_with("set.") && index().is_some() => {
            retain_word(arguments[0]);
            let mut hosted = HOSTED.lock().unwrap_or_else(PoisonError::into_inner);
            hosted.get_mut(index()?)?.fields.insert(field[4..].to_owned(), arguments[0]);
            Some(0)
        }
        "instanceof" | "instanceof.hosted" if index().is_some() => {
            let class = HOSTED.lock().unwrap_or_else(PoisonError::into_inner).get(index()?)?.class.clone();
            Some(i64::from(super::MODULE.get()?.hosted_is_a(&class, full)))
        }
        // `MenuType.register(name, supplier)`: the menu's type, by name.
        // The supplier is only the client's: a menu opens through its provider.
        "register" if full == "net/minecraft/world/inventory/MenuType" => {
            let name = read_string(arguments[0])?;
            let key = if name.contains(':') { name.clone() } else { format!("minecraft:{name}") };
            let word = add(Object::ModMenuType(name));
            super::items::record_mod_entry("minecraft:menu", Some(key), word);
            Some(word)
        }
        // Vanilla's menus, as `ChestMenu`'s `GENERIC_9x3`.
        field if full == "net/minecraft/world/inventory/MenuType" && field.starts_with("static.") => {
            let name = format!("minecraft:{}", field["static.".len()..].to_ascii_lowercase());
            Some(super::constant(Object::ModMenuType(name.clone()), |known| matches!(known, Object::ModMenuType(other) if *other == name)))
        }
        "instanceof" if full == "net/minecraft/world/inventory/MenuType" => Some(matches!(this, Some(Object::ModMenuType(_))).into()),
        "registerSerializer" if full == "net/minecraft/network/syncher/EntityDataSerializers" => {
            retain();
            SERIALIZERS.lock().unwrap_or_else(PoisonError::into_inner).push(arguments[0]);
            Some(0)
        }
        _ => return None,
    };
    Some(answer)
}

/// The class of a hosted object, for `instanceof.hosted`.
pub(super) fn class_of(index: usize) -> Option<String> {
    HOSTED.lock().unwrap_or_else(PoisonError::into_inner).get(index).map(|hosted| hosted.class.clone())
}
