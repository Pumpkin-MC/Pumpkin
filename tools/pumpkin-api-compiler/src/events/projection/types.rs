//! Conversions for event fields. Packet fields have different wire types.
use crate::events::{Conversion, Type};
use crate::named;
use heck::ToKebabCase;
use wit_encoder::Type as Wit;

pub(super) fn arc_dyn(ty: &Type, expected: &[&str]) -> bool {
    let Type::Named { path, args } = ty else {
        return false;
    };
    path == "std::sync::Arc" && matches!(args.as_slice(), [Type::Dyn(bounds)] if bounds == expected)
}

fn contains_resource(conversion: &Conversion) -> bool {
    match conversion {
        Conversion::OwnedResource
        | Conversion::SharedItemStack
        | Conversion::Dialog
        | Conversion::EntityWorld => true,
        Conversion::Option(inner) | Conversion::List(inner) => contains_resource(inner),
        Conversion::Tuple(items) => items.iter().any(contains_resource),
        _ => false,
    }
}

pub(super) fn map(ty: &Type) -> Result<(Wit, Conversion), String> {
    use Conversion as C;
    match ty {
        Type::Named { path, args } => match (path.as_str(), args.as_slice()) {
            ("Option", [inner]) => {
                let (ty, conversion) = map(inner)?;
                Ok((Wit::option(ty), C::Option(Box::new(conversion))))
            }
            ("Vec", [inner]) => {
                let (ty, conversion) = map(inner)?;
                Ok((Wit::list(ty), C::List(Box::new(conversion))))
            }
            ("std::sync::Arc", [Type::Named { path, args }])
                if args.is_empty()
                    && matches!(
                        path.as_str(),
                        "pumpkin_core::entity::player::Player" | "pumpkin_core::world::World"
                    ) =>
            {
                Ok((wit_name(path), C::OwnedResource))
            }
            _ if arc_dyn(ty, &["pumpkin_core::entity::EntityBase"]) => Ok((Wit::S32, C::EntityId)),
            ("pumpkin_util::math::vector3::Vector3", [inner]) if named(inner, "f64") => {
                Ok((Wit::named("position"), C::Position))
            }
            (_, []) => scalar(path),
            _ => Err(format!("unsupported generic type {ty:?}")),
        },
        Type::Reference {
            lifetime: Some(lifetime),
            mutable: false,
            target,
        } if lifetime == "'static"
            && (named(target, "pumpkin_data::Block")
                || named(target, "pumpkin_data::entity::EntityType")) =>
        {
            Ok((
                Wit::String,
                if named(target, "pumpkin_data::Block") {
                    C::BlockName
                } else {
                    C::EntityType
                },
            ))
        }
        Type::Reference {
            lifetime: Some(lifetime),
            mutable: false,
            target,
        } if lifetime == "'static" && named(target, "pumpkin_data::attributes::Attributes") => {
            Ok((Wit::named("attribute"), C::Registered))
        }
        Type::Tuple(items) => match items.as_slice() {
            [id, bytes] if named(id, "i32") && named(bytes, "bytes::Bytes") => {
                Ok((Wit::named("raw-packet"), C::RawPacket))
            }
            [
                Type::Reference {
                    lifetime: Some(l),
                    mutable: false,
                    target,
                },
                level,
            ] if l == "'static"
                && named(target, "pumpkin_data::Enchantment")
                && named(level, "i32") =>
            {
                Ok((Wit::named("enchantment-value"), C::EnchantmentValue))
            }
            _ => {
                let (types, conversions): (Vec<_>, Vec<_>) =
                    items.iter().map(map).collect::<Result<_, _>>()?;
                if conversions.iter().any(contains_resource) {
                    return Err(
                        "tuple containing owned resources has no host cleanup adapter".into(),
                    );
                }
                Ok((Wit::tuple(types), C::Tuple(conversions)))
            }
        },
        _ => Err(format!("unsupported field type {ty:?}")),
    }
}

fn wit_name(path: &str) -> Wit {
    let ident = path.rsplit_once("::").map_or(path, |(_, ident)| ident);
    Wit::named(ident.to_kebab_case())
}

fn scalar(path: &str) -> Result<(Wit, Conversion), String> {
    use Conversion as C;
    if let Some(ty) = crate::primitive(path) {
        return Ok((ty, C::Direct));
    }
    Ok(match path {
        "pumpkin_data::BlockStateId" => (Wit::U16, C::BlockStateId),
        "usize" => (Wit::U32, C::NarrowU32),
        "bytes::Bytes" => (Wit::list(Wit::U8), C::Bytes),
        "pumpkin_util::text::TextComponent" => (wit_name(path), C::OwnedResource),
        "pumpkin_data::item_stack::ItemStack" => (wit_name(path), C::SharedItemStack),
        "pumpkin_util::math::position::BlockPos" => (wit_name(path), C::BlockPosition),
        "uuid::Uuid"
        | "pumpkin_core::plugin::api::events::server::list_ping::ServerListPingAddress" => {
            (wit_name(path), C::Record)
        }
        "pumpkin_protocol::java::client::dialog::Dialog" => (wit_name(path), C::Dialog),
        "std::net::SocketAddr" => (Wit::String, C::SocketAddress),
        "pumpkin_data::BlockDirection"
        | "pumpkin_core::plugin::api::events::block::cauldron_level_change::CauldronChangeReason"
        | "pumpkin_core::plugin::api::events::entity::entity_dye::DyeColor" => {
            (Wit::String, C::DebugName)
        }
        "pumpkin_core::plugin::api::events::player::player_animation::PlayerAnimationType"
        | "pumpkin_core::plugin::api::events::world::portal_create::PortalType"
        | "pumpkin_core::plugin::api::events::world::structure_grow::TreeType" => {
            (Wit::String, C::DebugName)
        }
        _ => match crate::api::import_targets()?.get(path) {
            Some((_, wit)) => (Wit::named(wit), C::Registered),
            None => return Err(format!("no event mapping for {path}")),
        },
    })
}
