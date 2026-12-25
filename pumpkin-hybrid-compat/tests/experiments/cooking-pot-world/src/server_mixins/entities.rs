//! A code mod's entity types: what `EntityType.Builder` makes of the mod's factory, and the key
//! `Registry.register(BuiltInRegistries.ENTITY_TYPE, …)` gives it.

use super::{Object, add, argument, constant, values};
use pumpkin_hybrid_compat::aot::general_runtime::retain;
use std::sync::{Mutex, PoisonError};

/// An entity type a mod builds: its factory (the module's `EntityFactory`), category, size and
/// tracking range; its key once registered.
// The factory, category and size are what spawning the type reads (the entities stage).
#[allow(dead_code)]
struct ModEntityType {
    factory: i64,
    category: i64,
    size: (f32, f32),
    tracking_range: i32,
    update_interval: i32,
    key: Option<String>,
    fire_immune: bool,
    /// The module's `AttributeSupplier` of its default attributes, where the module compiles
    /// Minecraft's (0 without one).
    supplier: i64,
    /// Its default attributes (`FabricDefaultAttributeRegistry`): each attribute's key and the
    /// base value the mod gives, else the attribute's own default.
    attributes: Vec<(String, Option<f64>)>,
}

static TYPES: Mutex<Vec<ModEntityType>> = Mutex::new(Vec::new());
/// What rides each player's shoulder: the player and whether it is the left one.
static SHOULDERS: Mutex<Vec<((uuid::Uuid, bool), pumpkin_nbt::compound::NbtCompound)>> = Mutex::new(Vec::new());

/// Puts what `tag` is on a player's shoulder, nothing for an empty one, and tells who sees the
/// player: 1.21.1's `DATA_SHOULDER_LEFT` and `DATA_SHOULDER_RIGHT`, two `COMPOUND_TAG`s (16).
fn shoulder(player: &pumpkin_core::entity::player::Player, left: bool, tag: pumpkin_nbt::compound::NbtCompound) {
    let id = pumpkin_core::entity::EntityBase::get_entity(player).entity_id;
    let mut packet = Vec::new();
    pumpkin_protocol::ser::NetworkWriteExt::write_var_int(&mut packet, &pumpkin_protocol::codec::var_int::VarInt(id)).ok();
    packet.extend([if left { 19 } else { 20 }, 16]);
    packet.extend_from_slice(&pumpkin_nbt::Nbt::from(tag.clone()).write_unnamed());
    packet.push(0xFF);
    let side = (player.gameprofile.id, left);
    let mut shoulders = SHOULDERS.lock().unwrap_or_else(PoisonError::into_inner);
    shoulders.retain(|(of, _)| *of != side);
    if !tag.child_tags.is_empty() {
        shoulders.push((side, tag));
    }
    drop(shoulders);
    super::living::broadcast(id, true, "set_entity_data", &packet);
}

/// What rides the shoulders of a player that died or spectates, whose riders leave.
pub(super) fn riders_to_leave(player: &pumpkin_core::entity::player::Player) -> Vec<pumpkin_nbt::compound::NbtCompound> {
    if !player.living_entity.is_dead_or_dying() && !player.is_spectator() {
        return Vec::new();
    }
    let shoulders = SHOULDERS.lock().unwrap_or_else(PoisonError::into_inner);
    shoulders.iter().filter(|((of, _), _)| *of == player.gameprofile.id).map(|(_, tag)| tag.clone()).collect()
}

/// The data slots entity classes define, in order: the class and the serializer's word.
static DATA_SLOTS: Mutex<Vec<(String, i64)>> = Mutex::new(Vec::new());

/// The `AttributeSupplier.Builder`s being filled, by index.
static ATTRIBUTE_BUILDERS: Mutex<Vec<Vec<(String, Option<f64>)>>> = Mutex::new(Vec::new());

/// What `LivingEntity.createLivingAttributes()` starts from, in 1.21.1.
const LIVING_ATTRIBUTES: [&str; 17] = [
    "max_health",
    "knockback_resistance",
    "movement_speed",
    "armor",
    "armor_toughness",
    "max_absorption",
    "step_height",
    "scale",
    "gravity",
    "safe_fall_distance",
    "fall_damage_multiplier",
    "jump_strength",
    "oxygen_bonus",
    "burning_time",
    "explosion_knockback_resistance",
    "water_movement_efficiency",
    "movement_efficiency",
];

fn attribute_builder(attributes: Vec<(String, Option<f64>)>) -> i64 {
    let mut builders = ATTRIBUTE_BUILDERS.lock().unwrap_or_else(PoisonError::into_inner);
    builders.push(attributes);
    add(Object::AttributeBuilder(builders.len() - 1))
}

fn float(word: i64) -> f32 {
    f32::from_bits(word as u32)
}

pub(super) fn serve(class: &str, name: &str, this: Option<Object>, arguments: &[i64]) -> Option<Option<i64>> {
    let builder = || match this {
        Some(Object::ModEntityTypeBuilder(index)) => Some(index),
        _ => None,
    };
    let answer = match (class, name) {
        ("EntityType$Builder", "of") => {
            retain();
            let mut types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
            // Vanilla's defaults: 0.6 × 1.8, tracked within 5 chunks.
            types.push(ModEntityType {
                factory: arguments[0],
                category: arguments[1],
                size: (0.6, 1.8),
                tracking_range: 5,
                update_interval: 3,
                key: None,
                fire_immune: false,
                supplier: 0,
                attributes: Vec::new(),
            });
            Some(add(Object::ModEntityTypeBuilder(types.len() - 1)))
        }
        ("EntityType$Builder", "sized") => {
            let index = builder()?;
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.size = (float(arguments[0]), float(arguments[1]));
            Some(add(Object::ModEntityTypeBuilder(index)))
        }
        ("EntityType$Builder", "clientTrackingRange") => {
            let index = builder()?;
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.tracking_range = arguments[0] as i32;
            Some(add(Object::ModEntityTypeBuilder(index)))
        }
        ("EntityType$Builder", "updateInterval") => {
            let index = builder()?;
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.update_interval = arguments[0] as i32;
            Some(add(Object::ModEntityTypeBuilder(index)))
        }
        // What only the client or vanilla's spawning reads, which Pumpkin's entities decide.
        // shortcut: not kept; keep them when Pumpkin runs a mod's entity by its type.
        (
            "EntityType$Builder",
            "noSummon" | "noSave" | "canSpawnFarFromPlayer" | "immuneTo" | "eyeHeight"
            | "ridingOffset" | "nameTagOffset" | "passengerAttachments" | "vehicleAttachment",
        ) => Some(add(Object::ModEntityTypeBuilder(builder()?))),
        ("EntityType$Builder", "fireImmune") => {
            let index = builder()?;
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.fire_immune = true;
            Some(add(Object::ModEntityTypeBuilder(index)))
        }
        ("EntityType$Builder", "build") => Some(add(Object::ModEntityType(builder()?))),
        ("EntityDimensions", "scalable" | "fixed") if arguments.len() == 2 => {
            let (width, height) = (float(arguments[0]), float(arguments[1]));
            Some(add(Object::EntityDimensions(width, height, height * 0.85, name == "fixed")))
        }
        ("EntityDimensions", "scale" | "withEyeHeight" | "width" | "height" | "eyeHeight" | "fixed") => {
            let Some(Object::EntityDimensions(width, height, eyes, fixed)) = this else { return Some(None) };
            Some(match name {
                "scale" => {
                    let across = if fixed { 1.0 } else { float(arguments[0]) };
                    let up = if fixed { 1.0 } else { arguments.get(1).copied().map_or(across, float) };
                    add(Object::EntityDimensions(width * across, height * up, eyes * up, fixed))
                }
                "withEyeHeight" => add(Object::EntityDimensions(width, height, float(arguments[0]), fixed)),
                "width" => width.to_bits().into(),
                "height" => height.to_bits().into(),
                "eyeHeight" => eyes.to_bits().into(),
                _ => fixed.into(),
            })
        }
        ("EntityDimensions", "instanceof") => Some(matches!(this, Some(Object::EntityDimensions(..))).into()),
        // `createLivingAttributes()` and `Mob.createMobAttributes()` through any entity class.
        (_, "createLivingAttributes" | "createMobAttributes") => {
            let mut attributes: Vec<(String, Option<f64>)> =
                LIVING_ATTRIBUTES.iter().map(|name| (format!("minecraft:{name}"), None)).collect();
            if name == "createMobAttributes" {
                attributes.push(("minecraft:follow_range".into(), Some(16.0)));
            }
            Some(attribute_builder(attributes))
        }
        ("Attributes", field) if field.starts_with("static.") => {
            let key = format!("minecraft:{}", field[7..].to_ascii_lowercase());
            Some(add(Object::Attribute(key)))
        }
        // `add(attribute)` keeps its default; `add(attribute, base)` sets the base.
        ("AttributeSupplier$Builder", "add") => {
            let (Some(Object::AttributeBuilder(index)), Some(Object::Attribute(key))) = (this, argument(arguments[0])) else {
                return Some(None);
            };
            let base = arguments.get(1).map(|word| f64::from_bits(*word as u64));
            let mut builders = ATTRIBUTE_BUILDERS.lock().unwrap_or_else(PoisonError::into_inner);
            let attributes = builders.get_mut(index)?;
            attributes.retain(|(other, _)| *other != key);
            attributes.push((key, base));
            Some(add(Object::AttributeBuilder(index)))
        }
        ("FabricDefaultAttributeRegistry", "register") if argument(arguments[1]).is_none() => {
            let Some(Object::ModEntityType(kind)) = argument(arguments[0]) else { return Some(None) };
            let Some(supplier) = values::helper("supplier", "(Ljava/lang/Object;)Ljava/lang/Object;", &[arguments[1]]) else {
                return Some(None);
            };
            retain();
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(kind)?.supplier = supplier;
            Some(0)
        }
        ("DefaultAttributes", "getSupplier" | "hasSupplier") => {
            let Some(Object::ModEntityType(kind)) = argument(arguments[0]) else { return Some(None) };
            let supplier = TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(kind)?.supplier;
            Some(if name == "hasSupplier" { i64::from(supplier != 0) } else { supplier })
        }
        // By the id an entity's save has, which a bridge wraps in an `Optional`.
        ("Registry", "getHolder") if matches!(this, Some(Object::BuiltInRegistry("minecraft:attribute"))) => {
            let Some(Object::ResourceKey(key) | Object::Identifier(key)) = argument(arguments[0]) else { return Some(None) };
            let word = attribute(key.clone());
            let known = super::items::lookup_mod_entry("minecraft:attribute", &key).is_some() || super::bodies::attribute(word).is_some();
            Some(if known { word } else { 0 })
        }
        ("Registry" | "DefaultedRegistry", "getHolder" | "getHolderOrThrow") if matches!(this, Some(Object::BuiltInRegistry("minecraft:mob_effect"))) => {
            let Some(Object::ResourceKey(key) | Object::Identifier(key)) = argument(arguments[0]) else { return Some(None) };
            match super::items::own_entry("minecraft:mob_effect", &key) {
                Some(_) => Some(super::effects::holder(key)),
                None => (name == "getHolder").then_some(0),
            }
        }
        ("Registry" | "DefaultedRegistry", "wrapAsHolder") if matches!(this, Some(Object::BuiltInRegistry("minecraft:mob_effect"))) => {
            super::items::lookup_mod_key("minecraft:mob_effect", arguments[0]).map(super::effects::holder)
        }
        ("Holder" | "Holder$Reference", _) if matches!(this, Some(Object::Attribute(_) | Object::Effect(_))) => {
            let (registry, key) = match this {
                Some(Object::Attribute(key)) => ("minecraft:attribute", key),
                Some(Object::Effect(key)) => ("minecraft:mob_effect", key),
                _ => return Some(None),
            };
            match name {
                "value" => super::items::lookup_mod_entry(registry, &key),
                "getRegisteredName" => Some(super::string_of(&key)),
                "isBound" | "instanceof" => Some(1),
                "is" => Some(i64::from(match argument(arguments[0]) {
                    Some(Object::Attribute(other) | Object::Effect(other) | Object::ResourceKey(other) | Object::Identifier(other)) => other == key,
                    _ => false,
                })),
                "unwrapKey" => Some(add(Object::ResourceKey(key))),
                _ => return None,
            }
        }
        ("EntityType", "getDimensions" | "getWidth" | "getHeight" | "fireImmune") if matches!(this, Some(Object::ModEntityType(_))) => {
            let Some(Object::ModEntityType(kind)) = this else { return Some(None) };
            let types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
            let entry = types.get(kind)?;
            let ((width, height), fire_immune) = (entry.size, entry.fire_immune);
            drop(types);
            match name {
                "getWidth" => Some(width.to_bits().into()),
                "getHeight" => Some(height.to_bits().into()),
                "fireImmune" => Some(fire_immune.into()),
                _ => values::helper(
                    "dimensions",
                    "(FFFI)Ljava/lang/Object;",
                    &[width.to_bits().into(), height.to_bits().into(), 0, 0],
                ),
            }
        }
        ("EntityType" | "Holder" | "Holder$Reference", _) if matches!(this, Some(Object::ModEntityType(_))) => {
            let Some(Object::ModEntityType(kind)) = this else { return Some(None) };
            let id = key(kind);
            let named = |form: &dyn Fn(&str, &str) -> String| {
                let id = id.clone()?;
                let (space, path) = id.split_once(':')?;
                Some(form(space, path))
            };
            let description = || named(&|space, path| format!("entity.{space}.{}", path.replace('/', ".")));
            match name {
                "instanceof" => Some(1),
                // The type is its own holder.
                "builtInRegistryHolder" | "value" => Some(add(Object::ModEntityType(kind))),
                "unwrapKey" | "key" => id.map(|id| add(Object::ResourceKey(id))),
                "getRegisteredName" => id.map(|id| super::string_of(&id)),
                "create" if arguments.len() == 1 => create(kind, arguments[0]),
                "getCategory" => Some(TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(kind)?.category),
                "canSerialize" | "canSummon" | "trackDeltas" => Some(1),
                "clientTrackingRange" => Some(TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(kind)?.tracking_range.into()),
                "updateInterval" => Some(update_interval(kind).into()),
                "getDescriptionId" => description().map(|text| super::string_of(&text)),
                "getDescription" => description()
                    .map(|key| add(super::texts::text(pumpkin_util::text::TextComponent::translate(key, [])))),
                "toString" => description().map(|text| super::string_of(&text)),
                "toShortString" => named(&|_, path| path.to_owned()).map(|text| super::string_of(&text)),
                "getDefaultLootTable" => named(&|space, path| format!("{space}:entities/{path}")).map(|key| add(Object::ResourceKey(key))),
                "is" => match argument(arguments[0]) {
                    Some(Object::Tag(_, tag)) => {
                        let number = pumpkin_data::entity::EntityType::from_name(&id?)?.id;
                        Some(super::items::tagged(pumpkin_data::tag::RegistryKey::EntityType, number, &tag).into())
                    }
                    Some(Object::ResourceKey(other) | Object::Identifier(other)) => Some((id? == other).into()),
                    _ => None,
                },
                _ => return None,
            }
        }
        ("FabricDefaultAttributeRegistry", "register") => {
            let (Some(Object::ModEntityType(kind)), Some(Object::AttributeBuilder(index))) = (argument(arguments[0]), argument(arguments[1])) else {
                return Some(None);
            };
            let attributes = ATTRIBUTE_BUILDERS.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.clone();
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(kind)?.attributes = attributes;
            Some(0)
        }
        // `SynchedEntityData.defineId(Foo.class, serializer)`: the class's next data slot.
        // shortcut: numbered within the class alone; vanilla counts its superclasses' slots
        // first, which the entities' sync to the client needs (the spawning stage).
        ("SynchedEntityData", "defineId") => {
            let owner = match argument(arguments[0]) {
                Some(Object::HostedClass(class)) => class,
                _ => super::MODULE.get()?.class_of(arguments[0])?.1?.to_owned(),
            };
            let mut slots = DATA_SLOTS.lock().unwrap_or_else(PoisonError::into_inner);
            let index = slots.iter().filter(|(class, _)| *class == owner).count();
            retain();
            slots.push((owner.clone(), arguments[1]));
            Some(add(Object::DataAccessor(owner, index)))
        }
        // Vanilla's data serializers and mob effects, each its own object.
        // shortcut: an effect is its name alone; give it Pumpkin's effect when a mod applies one.
        (owner @ ("EntityDataSerializers" | "MobEffects"), field) if field.starts_with("static.") => {
            let package = if owner == "MobEffects" { "net/minecraft/world/effect" } else { "net/minecraft/network/syncher" };
            let (class, name) = (format!("{package}/{owner}"), field[7..].to_owned());
            Some(constant(Object::ServerConstant(class.clone(), name.clone()), move |known| {
                matches!(known, Object::ServerConstant(c, n) if *c == class && *n == name)
            }))
        }
        // `new MobEffectInstance(effect, duration, amplifier[, ambient, visible[, icon]])` and
        // its copy: the effect by its `MobEffects` field, which `addEffect` gives Pumpkin.
        ("MobEffectInstance", "<init>") => {
            let made = match argument(arguments[0])? {
                Object::ServerConstant(_, effect) => Object::EffectInstance(effect, arguments[1] as i32, arguments[2] as i32),
                copy @ Object::EffectInstance(..) => copy,
                _ => return Some(None),
            };
            Some(add(made))
        }
        ("MobEffectInstance", "getAmplifier" | "get.duration" | "getDuration" | "getEffect") => {
            let Some(Object::EffectInstance(effect, duration, amplifier)) = this else { return Some(None) };
            Some(match name {
                "getAmplifier" => i64::from(amplifier),
                "getEffect" => {
                    let class = "net/minecraft/world/effect/MobEffects".to_owned();
                    constant(Object::ServerConstant(class.clone(), effect.clone()), move |known| {
                        matches!(known, Object::ServerConstant(c, n) if *c == class && *n == effect)
                    })
                }
                _ => i64::from(duration),
            })
        }
        ("MobEffectInstance", "instanceof") => Some(matches!(this, Some(Object::EffectInstance(..))).into()),
        ("EntityDataAccessor", "instanceof") => Some(matches!(this, Some(Object::DataAccessor(..))).into()),
        // A player's shoulders, `CompoundTag`s of what rides there.
        // shortcut: only while the server runs (Cobblemon recalls the Pokémon at the next start);
        // keep them in the player's data when a mod loses something by it.
        ("Player" | "ServerPlayer", "getShoulderEntityLeft" | "getShoulderEntityRight") => {
            let Some(Object::Player(player)) = &this else { return Some(None) };
            let side = (player.gameprofile.id, name.ends_with("Left"));
            let shoulders = SHOULDERS.lock().unwrap_or_else(PoisonError::into_inner);
            let tag = shoulders.iter().find(|(of, _)| *of == side).map(|(_, tag)| tag.clone());
            Some(super::codecs::new_compound(tag.unwrap_or_default()))
        }
        ("Player" | "ServerPlayer", "setShoulderEntityLeft" | "setShoulderEntityRight") => {
            let Some(Object::Player(player)) = &this else { return Some(None) };
            let Some(tag) = argument(arguments[0]).and_then(|tag| super::engine_hooks::compound(&tag, |tag| tag.clone())) else {
                return Some(None);
            };
            shoulder(player, name.ends_with("Left"), tag);
            Some(0)
        }
        ("Player" | "ServerPlayer", "setEntityOnShoulder") => {
            let Some(Object::Player(player)) = &this else { return Some(None) };
            let entity = pumpkin_core::entity::EntityBase::get_entity(player.as_ref());
            if entity.has_vehicle() || !entity.on_ground.load(std::sync::atomic::Ordering::Relaxed) || entity.is_in_water() || entity.is_in_powder_snow() {
                return Some(Some(0));
            }
            let Some(tag) = argument(arguments[0]).and_then(|tag| super::engine_hooks::compound(&tag, |tag| tag.clone())) else {
                return Some(None);
            };
            let taken = |left: bool| {
                let shoulders = SHOULDERS.lock().unwrap_or_else(PoisonError::into_inner);
                shoulders.iter().any(|(of, _)| *of == (player.gameprofile.id, left))
            };
            let Some(left) = [true, false].into_iter().find(|left| !taken(*left)) else { return Some(Some(0)) };
            shoulder(player, left, tag);
            Some(1)
        }
        // Only the mod's own: the engine keeps its parrots.
        ("Player" | "ServerPlayer", "respawnEntityOnShoulder") => {
            let Some(Object::Player(player)) = &this else { return Some(None) };
            super::engine_hooks::shoulder_left(player, arguments[0]).map(|()| 0)
        }
        ("EntityType", "instanceof") => Some(matches!(this, Some(Object::ModEntityType(_))).into()),
        ("Registry", "register")
            if arguments.len() == 3
                && matches!(argument(arguments[0]), Some(Object::BuiltInRegistry("minecraft:entity_type"))) =>
        {
            let (Some(Object::Identifier(id)), Some(Object::ModEntityType(index))) = (argument(arguments[1]), argument(arguments[2])) else {
                return Some(None);
            };
            TYPES.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index)?.key = Some(id);
            Some(arguments[2])
        }
        _ => return None,
    };
    Some(answer)
}

/// The holder of an attribute, one for each key.
pub(super) fn attribute(key: String) -> i64 {
    constant(Object::Attribute(key.clone()), move |known| matches!(known, Object::Attribute(other) if *other == key))
}

/// A new entity of the type in the level, as the mod's factory makes it.
pub(super) fn create(kind: usize, level: i64) -> Option<i64> {
    let factory = TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(kind)?.factory;
    match super::MODULE.get()?.run_lambda(factory, &[add(Object::ModEntityType(kind)), level])? {
        Ok((0, word)) if word != 0 => Some(word),
        Ok((status, _)) => {
            super::warn(&format!("{}: su fábrica terminó con el estado {status}", key(kind).unwrap_or_default()));
            None
        }
        Err(error) => {
            super::warn(&format!("{}: {error}", key(kind).unwrap_or_default()));
            None
        }
    }
}

pub(super) fn update_interval(kind: usize) -> i32 {
    TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(kind).map_or(3, |entry| entry.update_interval)
}

/// The registered types, by index and key.
pub(super) fn registered() -> Vec<(usize, &'static str)> {
    let types = TYPES.lock().unwrap_or_else(PoisonError::into_inner);
    types
        .iter()
        .enumerate()
        .filter_map(|(kind, entry)| Some((kind, &*Box::leak(entry.key.clone()?.into_boxed_str()))))
        .collect()
}

/// The key of a mod's entity type, once registered.
pub(super) fn key(index: usize) -> Option<String> {
    TYPES.lock().unwrap_or_else(PoisonError::into_inner).get(index)?.key.clone()
}

/// Entity types registered by code mods (`Registry.register(BuiltInRegistries.ENTITY_TYPE, …)`),
/// projected onto `BLOCK_DISPLAY`; their own packets (`living`) tell the clients the real type.
pub(super) fn dynamic_entity_types()
    -> Vec<(pumpkin_data::entity::EntityType, &'static pumpkin_data::entity::EntityType)>
{
    use pumpkin_data::entity::EntityType;
    TYPES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter_map(|entry| {
            let key = entry.key.clone()?;
            let entity = EntityType {
                client_tracking_range: u32::try_from(entry.tracking_range).unwrap_or(5).max(1),
                dimension: [entry.size.0, entry.size.1],
                eye_height: entry.size.1 * 0.85,
                attackable: Some(true),
                fire_immune: entry.fire_immune,
                update_interval: u32::try_from(entry.update_interval).unwrap_or(3).max(1),
                resource_name: Box::leak(key.into_boxed_str()),
                ..EntityType::BLOCK_DISPLAY.clone()
            };
            Some((entity, &EntityType::BLOCK_DISPLAY))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn floats_cross_as_their_bits() {
        assert_eq!(super::float(i64::from(0.6f32.to_bits())), 0.6);
    }
}
