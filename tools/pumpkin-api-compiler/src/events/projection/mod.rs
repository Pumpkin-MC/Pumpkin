//! Project the current Rust API into wire fields. Historical migrations live separately.
mod types;
use crate::events::{Conversion, Event, FieldDefault, ResolvedEvent, Type};
use crate::named;
use heck::ToKebabCase;
use std::collections::BTreeMap;
use wit_encoder::Type as Wit;

pub(super) fn resolve_event<'a>(name: &str, core: &'a Event) -> Result<ResolvedEvent<'a>, String> {
    let case = match name {
        "PlayerSwapHandItemsEvent" => "player-swap-hands".into(),
        _ => name.strip_suffix("Event").unwrap_or(name).to_kebab_case(),
    };
    let mut event = ResolvedEvent {
        core,
        record: format!("{case}-event"),
        case,
        fields: Vec::new(),
        extensions: Vec::new(),
        defaults: BTreeMap::new(),
    };
    for field in &core.fields {
        let source = field.name.as_str();
        match source {
            "chunk" | "chunk_pos" => {
                check_chunk(name, &field.ty)?;
                event.push("chunk-x".into(), Wit::S32, Conversion::ChunkX, vec![source]);
                event.push("chunk-z".into(), Wit::S32, Conversion::ChunkZ, vec![source]);
            }
            "level_requirements" | "enchantment_id" | "enchantment_level"
                if name == "PrepareItemEnchantEvent" =>
            {
                if !matches!(&field.ty, Type::Array { element, len: 3 } if named(element, "i32")) {
                    return Err(format!("expected [i32; 3] for {source}"));
                }
                if source == "level_requirements" {
                    event.push(
                        "offers".into(),
                        Wit::list(Wit::named("enchantment-offer")),
                        Conversion::EnchantmentOffers,
                        vec!["level_requirements", "enchantment_id", "enchantment_level"],
                    );
                }
            }
            "target" if name == "PlayerInteractEntityEvent" => {
                if !types::arc_dyn(&field.ty, &["pumpkin_core::entity::EntityBase"]) {
                    return Err("target: expected entity handle".into());
                }
                event.push(
                    "entity-id".into(),
                    Wit::S32,
                    Conversion::PlayerWorldEntityId,
                    vec![source],
                );
            }
            "clicked_face" if name == "PlayerInteractEvent" => {
                if !matches!(&field.ty, Type::Named { path, args } if path == "Option" && matches!(args.as_slice(), [inner] if named(inner, "pumpkin_data::BlockDirection")))
                {
                    return Err("clicked_face: expected Option<BlockDirection>".into());
                }
                event.push(
                    "clicked-face".into(),
                    Wit::option(Wit::named("block-direction")),
                    Conversion::Option(Box::new(Conversion::Registered)),
                    vec![source],
                );
            }
            "packet" if name == "PacketSentEvent" => {
                if !types::arc_dyn(&field.ty, &["std::any::Any", "Send", "Sync"]) {
                    return Err("unsupported clientbound packet representation".into());
                }
                event.push(
                    "packet".into(),
                    Wit::named("clientbound-packet"),
                    Conversion::ClientboundPacket,
                    vec!["player", source],
                );
            }
            _ => {
                let (ty, conversion) = if source == "player_uuid"
                    && matches!(name, "AsyncPlayerPreLoginEvent" | "PlayerPreLoginEvent")
                    && named(&field.ty, "uuid::Uuid")
                {
                    (Wit::String, Conversion::Text)
                } else {
                    types::map(&field.ty).map_err(|e| format!("{source}: {e}"))?
                };
                if let Some(default) = field.default {
                    // Several unrelated Rust values share the WIT string representation.
                    let compatible = match default {
                        FieldDefault::White => named(
                            &field.ty,
                            "pumpkin_core::plugin::api::events::entity::entity_dye::DyeColor",
                        ),
                        FieldDefault::None => matches!(conversion, Conversion::Option(_)),
                        _ => conversion == Conversion::BlockName,
                    };
                    if !compatible {
                        return Err(format!(
                            "{source}: incompatible default {default:?} for {ty}"
                        ));
                    }
                    event.defaults.insert(source, default);
                    if field.hidden {
                        continue;
                    }
                }
                if let Some(extension) = &field.extension {
                    event.push_extension(
                        extension,
                        wire_name(name, source),
                        ty,
                        conversion,
                        vec![source],
                    )?;
                    continue;
                }
                if source == "entity"
                    && matches!(
                        name,
                        "HangingBreakEvent" | "HangingBreakByEntityEvent" | "HangingPlaceEvent"
                    )
                {
                    if conversion != Conversion::EntityId {
                        return Err("entity: expected entity handle".into());
                    }
                    event.push(
                        "target-world".into(),
                        Wit::named("world"),
                        Conversion::EntityWorld,
                        vec![source],
                    );
                }
                event.push(wire_name(name, source), ty, conversion, vec![source]);
                if name == "PacketReceivedEvent" && source == "player" {
                    event.push(
                        "packet".into(),
                        Wit::named("serverbound-packet"),
                        Conversion::ServerboundPacket,
                        vec!["player", "packet_id", "payload"],
                    );
                }
            }
        }
    }

    for field in &core.fields {
        if field.extension.is_some()
            && !event
                .extensions
                .iter()
                .any(|e| e.fields.iter().any(|f| f.sources == [field.name.as_str()]))
        {
            return Err(format!(
                "{}: extensions are unsupported on a projected field",
                field.name
            ));
        }
        if field.default.is_some() && !event.defaults.contains_key(field.name.as_str()) {
            return Err(format!(
                "{}: unsupported default on a projected field",
                field.name
            ));
        }
    }

    // Two WIT records differ from core declaration order.
    let reorder = match name {
        "BlockBurnEvent" => Some(("target-world", 3)),
        "PacketSentEvent" => Some(("packet", 1)),
        _ => None,
    };
    if let Some((field, index)) = reorder {
        let pos = event
            .fields
            .iter()
            .position(|f| f.name == field)
            .ok_or_else(|| format!("missing {field}"))?;
        if index >= event.fields.len() {
            return Err(format!("invalid offset for {field}"));
        }
        let moved = event.fields.remove(pos);
        event.fields.insert(index, moved);
    }
    event.validate()?;
    Ok(event)
}

fn check_chunk(name: &str, ty: &Type) -> Result<(), String> {
    let Type::Named { path, args } = ty else {
        return Err("expected chunk type".into());
    };
    let valid = match (name, path.as_str(), args.as_slice()) {
        ("ChunkSave", "std::sync::Arc", [Type::Named { path, args }])
            if path == "tokio::sync::RwLock" =>
        {
            matches!(args.as_slice(), [inner] if named(inner, "pumpkin_world::chunk::ChunkData"))
        }
        ("ChunkLoad" | "ChunkSend", "std::sync::Arc", [inner]) => {
            named(inner, "pumpkin_world::chunk::ChunkData")
        }
        (_, "pumpkin_util::math::vector2::Vector2", [inner]) => named(inner, "i32"),
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(format!("unsupported chunk type {ty:?}"))
    }
}

// Some fields are returned by getters but ignored when reconstructing core events.
fn wire_name(event: &str, field: &str) -> String {
    match (event, field) {
        ("PlayerPermissionCheckEvent", "result") => "permission-result",
        ("BlockRedstoneEvent", "block_state_id") => "state-id",
        ("BlockBreakEvent", "drop") => "should-drop",
        ("EntityMountEvent", "mount_id") => "mounted-id",
        ("GenericGameEvent", "event_key") => "event-id",
        ("GenericGameEvent", "position")
        | ("PortalCreateEvent" | "StructureGrowEvent", "block_pos") => "pos",
        ("EnchantItemEvent", "exp_level_cost") => "cost",
        ("DialogClickActionEvent", "payload") => "payload",
        (_, "payload") => "raw-payload",
        (_, "world") => "target-world",
        (_, "block_position") => "block-pos",
        (_, "from") => "from-position",
        (_, "to") => "to-position",
        (_, "entity") => "entity-id",
        (_, "remover") => "remover-entity-id",
        (_, "source_entity") => "source-entity-id",
        (_, "target") => "target-entity-id",
        _ => return field.to_kebab_case(),
    }
    .into()
}

#[cfg(test)]
mod tests;
