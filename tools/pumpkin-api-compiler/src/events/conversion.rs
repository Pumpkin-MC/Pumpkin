//! Host event conversions and selective writeback.
use super::{Conversion, FieldDefault, ResolvedEvent, WireField, Writeback};
use heck::{ToSnakeCase, ToUpperCamelCase};
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use wit_encoder::Type as Wit;

fn needs_clone(ty: &Wit) -> bool {
    match ty {
        Wit::String | Wit::List(_) => true,
        Wit::Option(inner) => needs_clone(inner),
        Wit::Tuple(items) => items.types().iter().any(needs_clone),
        _ => false,
    }
}

fn direct(conversion: &Conversion) -> bool {
    match conversion {
        Conversion::Direct => true,
        Conversion::Tuple(items) => !items.is_empty() && items.iter().all(direct),
        Conversion::Option(inner) | Conversion::List(inner) => direct(inner),
        _ => false,
    }
}

// Each layer either finishes with all its handles or cleans up its own partial result.
fn resource(
    conversion: &Conversion,
    value: TokenStream,
    input: TokenStream,
) -> Option<(TokenStream, Option<TokenStream>)> {
    match conversion {
        Conversion::OwnedResource => Some((
            quote!(state.add(#value.clone())),
            Some(quote!(take_event_resource(state, #input))),
        )),
        Conversion::EntityWorld => Some((
            quote!(state.add(#value.get_entity().world.load_full())),
            None,
        )),
        Conversion::Dialog => Some((
            quote!(dialog::protocol_dialog_to_wasm(state, &#value)),
            Some(quote!(dialog::take_dialog(state, #input))),
        )),
        Conversion::SharedItemStack => Some((
            quote!(state.add(Arc::new(tokio::sync::Mutex::new(#value.clone())))),
            None,
        )),
        Conversion::Option(inner) => {
            let (add, take) = resource(inner, quote!(item), quote!(handle))?;
            Some((
                quote!(#value.as_ref().map(|item| #add).transpose()),
                take.map(|expr| quote!(#input.map(|handle| #expr).transpose())),
            ))
        }
        Conversion::List(inner) => {
            let (add, take) = resource(inner, quote!(item), quote!(handle))?;
            Some((
                quote!(map_event_resources(state, #value.iter(), |state, item| #add)),
                take.map(|expr| {
                    let callback = if **inner == Conversion::OwnedResource {
                        quote!(take_event_resource)
                    } else {
                        quote!(|state, handle| #expr)
                    };
                    quote!(consume_event_resources(state, #input, #callback))
                }),
            ))
        }
        _ => None,
    }
}

enum Value {
    ReadOnly(TokenStream),
    Both(TokenStream, TokenStream),
    Resource,
}

fn value_conversion(
    event: &ResolvedEvent<'_>,
    field: &WireField<'_>,
    value: &TokenStream,
    input: &TokenStream,
) -> Result<Value, String> {
    let (outgoing, incoming) = match &field.conversion {
        conversion if direct(conversion) => {
            let output = if needs_clone(&field.ty) {
                quote!(#value.clone())
            } else {
                value.clone()
            };
            (output, input.clone())
        }
        Conversion::NarrowU32 => (quote!(#value as u32), quote!(#input as usize)),
        Conversion::BlockName => {
            let name = if event.case == "player-interact" {
                quote!(#value.name.to_string())
            } else {
                quote!(to_wasm_block_name(#value))
            };
            (name, quote!(from_wasm_block_name(&#input)))
        }
        Conversion::EntityType => (
            quote!(to_wasm_entity_type(#value)),
            quote!(from_wasm_entity_type(&#input)),
        ),
        Conversion::Text => (
            quote!(#value.to_string()),
            quote!(#input.parse().unwrap_or_default()),
        ),
        Conversion::SocketAddress => (
            quote!(#value.to_string()),
            quote! {
                #input.parse().unwrap_or_else(|_| {
                    std::net::SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 0))
                })
            },
        ),
        Conversion::DebugName | Conversion::EntityId => {
            let out = if field.conversion == Conversion::EntityId {
                quote!(#value.get_entity().entity_id)
            } else {
                quote!(format!("{:?}", #value))
            };
            return Ok(Value::ReadOnly(out));
        }
        Conversion::Option(inner)
            if **inner == Conversion::EntityId || **inner == Conversion::DebugName =>
        {
            let out = if **inner == Conversion::EntityId {
                quote!(#value.as_ref().map(|e| e.get_entity().entity_id))
            } else {
                quote!(#value.map(|d| format!("{d:?}")))
            };
            return Ok(Value::ReadOnly(out));
        }
        Conversion::List(inner) if **inner == Conversion::RawPacket => (
            quote! {
                #value.iter().map(|(id, payload)| pumpkin::plugin::event::RawPacket {
                    packet_id: *id,
                    payload: payload.to_vec(),
                }).collect()
            },
            quote!(#input.into_iter().map(|p| (p.packet_id, p.payload.into())).collect()),
        ),
        Conversion::List(inner) if **inner == Conversion::EnchantmentValue => (
            quote! {
                #value.iter().map(|(enc, level)| pumpkin::plugin::event::EnchantmentValue {
                    enchantment: (*enc).into(),
                    level: *level as u32,
                }).collect()
            },
            quote! {
                #input.into_iter().map(|ev| (
                    ev.enchantment.into(),
                    ev.level as i32,
                )).collect()
            },
        ),
        Conversion::List(inner) if matches!(inner.as_ref(), Conversion::Tuple(v) if v.as_slice() == [Conversion::BlockPosition, Conversion::BlockStateId]) => {
            (
                quote!(#value.iter().map(|(pos, id)| ((*pos).into(), id.as_u16())).collect()),
                quote! {
                    #input.into_iter().map(|(pos, id)| (
                        pos.into(),
                        pumpkin_data::BlockStateId::new_or_air(id),
                    )).collect()
                },
            )
        }
        Conversion::Record if field.ty == Wit::named("server-list-ping-address") => (
            quote! {
                pumpkin::plugin::event::ServerListPingAddress {
                    host: #value.host().to_string(),
                    port: #value.port(),
                }
            },
            quote! {
                pumpkin_core::plugin::server::list_ping::ServerListPingAddress::new(
                    #input.host, #input.port,
                )
            },
        ),
        Conversion::Option(inner)
            if matches!(**inner, Conversion::Registered | Conversion::BlockPosition)
                || (**inner == Conversion::Record
                    && field.ty == Wit::option(Wit::named("uuid"))) =>
        {
            (
                quote!(#value.map(Into::into)),
                quote!(#input.map(Into::into)),
            )
        }
        Conversion::Record if field.ty == Wit::named("uuid") => {
            (quote!(#value.into()), quote!(#input.into()))
        }
        Conversion::Registered | Conversion::Position | Conversion::BlockPosition => {
            (quote!(#value.into()), quote!(#input.into()))
        }
        Conversion::OwnedValue => (quote!(#value.clone().into()), quote!(#input.into())),
        Conversion::Option(inner) if **inner == Conversion::OwnedValue => (
            quote!(#value.clone().map(Into::into)),
            quote!(#input.map(Into::into)),
        ),
        Conversion::Bytes => (quote!(#value.to_vec()), quote!(#input.into())),
        Conversion::Option(inner) if **inner == Conversion::Bytes => (
            quote!(#value.as_ref().map(|bytes| bytes.to_vec())),
            quote!(#input.map(Into::into)),
        ),
        Conversion::List(inner) if **inner == Conversion::BlockPosition => (
            quote!(#value.iter().copied().map(Into::into).collect()),
            quote!(#input.into_iter().map(Into::into).collect()),
        ),
        Conversion::BlockStateId => (
            quote!(#value.as_u16()),
            quote!(pumpkin_data::BlockStateId::new_or_air(#input)),
        ),
        _ => return Ok(Value::Resource),
    };
    Ok(Value::Both(outgoing, incoming))
}

pub(super) fn generate(event: &ResolvedEvent<'_>) -> Result<String, String> {
    let live_target = event
        .fields
        .iter()
        .any(|field| field.conversion == Conversion::PlayerWorldEntityId);
    // Reconstructing the record would erase read-only snapshots for later listeners.
    let selective = matches!(event.core.writeback, Writeback::Only(_))
        || event
            .defaults
            .values()
            .any(|d| matches!(d, FieldDefault::None));
    let mut lookup = None;
    let mut retarget = None;
    let mut encode = Vec::new();
    let mut decode = Vec::new();
    let mut assignments = Vec::new();
    let mut updates = Vec::new();
    let mut reconstruct = true;
    let mut allocations = Vec::new();
    let mut handles = Vec::new();
    let mut takes = Vec::new();
    for (name, default) in &event.defaults {
        let core = format_ident!("{}", name);
        let expr = match default {
            FieldDefault::Air => quote!(&Block::AIR),
            FieldDefault::Snow => quote!(&Block::SNOW),
            FieldDefault::Water => quote!(&Block::WATER),
            FieldDefault::Ice => quote!(&Block::ICE),
            FieldDefault::Fire => quote!(&Block::FIRE),
            FieldDefault::White => {
                quote!(pumpkin_core::plugin::entity::entity_dye::DyeColor::White)
            }
            FieldDefault::None => quote!(None),
        };
        decode.push(quote!(#core: #expr));
    }
    for field in &event.fields {
        if field.writable
            && selective
            && matches!(
                field.conversion,
                Conversion::ServerboundPacket
                    | Conversion::ClientboundPacket
                    | Conversion::EnchantmentOffers
                    | Conversion::ChunkX
                    | Conversion::ChunkZ
            )
        {
            return Err(format!(
                "{}: selective writeback requires an adapter for {}",
                event.record, field.name
            ));
        }
        match field.conversion {
            Conversion::ServerboundPacket | Conversion::ClientboundPacket => {
                let method = if field.conversion == Conversion::ServerboundPacket {
                    quote!(serverbound)
                } else {
                    quote!(clientbound)
                };
                encode.push(quote!(packet: server::#method(self)));
                reconstruct = false;
                continue;
            }
            Conversion::EnchantmentOffers => {
                encode.push(quote!(offers: enchantment::offers(self)));
                takes.push(quote! {
                    let (level_requirements, enchantment_id, enchantment_level) =
                        enchantment::decode_offers(data.offers);
                });
                decode.push(quote!(
                    level_requirements,
                    enchantment_id,
                    enchantment_level
                ));
                continue;
            }
            Conversion::ChunkX => {
                let (position, chunk) = match event.case.as_str() {
                    "chunk-load" | "chunk-save" => (
                        quote!(
                            self.chunk
                                .try_read()
                                .map_or((0, 0), |guard| (guard.x, guard.z))
                        ),
                        quote!(chunk: Arc::new(tokio::sync::RwLock::new(world::chunk(data.chunk_x, data.chunk_z)))),
                    ),
                    "chunk-send" => (
                        quote!((self.chunk.x, self.chunk.z)),
                        quote!(chunk: Arc::new(world::chunk(data.chunk_x, data.chunk_z))),
                    ),
                    _ => (
                        quote!((self.chunk_pos.x, self.chunk_pos.y)),
                        quote!(chunk_pos: pumpkin_util::math::vector2::Vector2::new(data.chunk_x, data.chunk_z)),
                    ),
                };
                allocations.push(quote!(let (chunk_x, chunk_z) = #position;));
                encode.push(quote!(chunk_x, chunk_z));
                decode.push(chunk);
                continue;
            }
            Conversion::ChunkZ => continue,
            _ => {}
        }
        let [source] = field.sources.as_slice() else {
            return Err(format!(
                "{}: missing projection for {}",
                event.record, field.name
            ));
        };
        let core = format_ident!("{}", source);
        let wire = format_ident!("{}", field.name.to_snake_case());
        let value = quote!(self.#core);
        let input = quote!(data.#wire);
        if field.conversion == Conversion::PlayerWorldEntityId {
            // Creation needs a live target. During writeback a stale id leaves the target intact.
            encode.push(quote!(#wire: #value.get_entity().entity_id));
            lookup = Some(quote! {
                let #core = handle_player.world().get_entity_by_id(#input)
                    .ok_or_else(|| wasmtime::Error::msg("entity not found"))?;
            });
            decode.push(quote!(#core));
            if field.writable {
                retarget = Some(quote! {
                    if #input != #value.get_entity().entity_id
                        && let Some(target) = self.player.world().get_entity_by_id(#input)
                    {
                        #value = target;
                    }
                });
            }
            continue;
        }
        let (outgoing, incoming) = match value_conversion(event, field, &value, &input)? {
            Value::Both(to, from) => (to, from),
            Value::ReadOnly(to) => {
                if field.writable {
                    return Err(format!(
                        "{}: no reverse mapping for {}",
                        event.record, field.name
                    ));
                }
                reconstruct &= event.defaults.contains_key(source);
                encode.push(quote!(#wire: #to));
                continue;
            }
            Value::Resource => {
                let conversion = &field.conversion;

                let Some((allocate, mut take)) = resource(conversion, value, input) else {
                    return Err(format!(
                        "{}: unsupported conversion for {}: {:?}",
                        event.record, field.name, conversion
                    ));
                };
                if field.conversion == Conversion::SharedItemStack && field.writable {
                    take = Some(quote!(enchantment::take_item(state, data.#wire)));
                }
                let handle = format_ident!("handle_{}", wire);
                // Failed allocations must release all earlier fields of this record.
                let add = if event.case == "entity-dye" && *source == "player" {
                    // v0.2 still exposes the dye event without a player when the table is full.
                    quote!(#allocate.unwrap_or_default())
                } else if handles.is_empty() {
                    quote!(#allocate?)
                } else {
                    quote! {
                        match #allocate {
                            Ok(handle) => handle,
                            Err(error) => {
                                #(#handles.cleanup_event(state);)*
                                return Err(error);
                            }
                        }
                    }
                };
                allocations.push(quote!(let #handle = #add;));
                if field.writable {
                    let expr = take.as_ref().ok_or_else(|| {
                        format!("{}: no reverse mapping for {}", event.record, field.name)
                    })?;
                    updates.push(quote!(let #handle = #expr;));
                } else if live_target {
                    updates.push(quote!(take_event_resource(state, data.#wire)?;));
                } else {
                    updates.push(quote!(data.#wire.cleanup_event(state);));
                }
                // Delay error propagation until all incoming handles have been consumed.
                let incoming = if let Some(take) = take {
                    if live_target {
                        takes.push(quote!(let #handle = #take?;));
                        quote!(#handle)
                    } else {
                        takes.push(quote!(let #handle = #take;));
                        quote!(#handle?)
                    }
                } else if event.defaults.contains_key(source) {
                    takes.push(quote!(data.#wire.cleanup_event(state);));
                    quote!()
                } else {
                    reconstruct = false;
                    quote!()
                };
                handles.push(handle.clone());
                (quote!(#handle), incoming)
            }
        };
        encode.push(quote!(#wire: #outgoing));
        if !event.defaults.contains_key(source) {
            decode.push(quote!(#core: #incoming));
        }
        if field.writable {
            assignments.push((core, incoming));
        }
    }

    if live_target
        && (handles.len() != 1
            || !matches!(event.core.writeback, Writeback::Only(_))
            || !event.fields.iter().any(|f| {
                f.name == "player"
                    && !f.writable
                    && f.ty == Wit::named("player")
                    && f.conversion == Conversion::OwnedResource
            }))
    {
        return Err(format!(
            "{}: live entity adapter requires one read-only player handle and selective writeback",
            event.record
        ));
    }
    let payload = syn::parse_str::<syn::Path>(&event.core.path).map_err(|e| e.to_string())?;
    let record = format_ident!("{}", event.record.to_upper_camel_case());
    let state = if !handles.is_empty() {
        quote!(state)
    } else {
        quote!(_state)
    };
    let from = if selective {
        quote!()
    } else if !event.extensions.is_empty() {
        if !reconstruct {
            return Err(format!("{} cannot reconstruct the event", event.record));
        }
        // Handlers built against the original record must not reset the extension fields.
        let kept = event
            .extensions
            .iter()
            .flat_map(|e| &e.fields)
            .map(|field| {
                let core = format_ident!("{}", field.sources[0]);
                if needs_clone(&field.ty)
                    || resource(&field.conversion, quote!(_), quote!(_)).is_some()
                {
                    quote!(#core: self.#core.clone())
                } else {
                    quote!(#core: self.#core)
                }
            });
        quote! {
            fn apply_wasm_event(&mut self, data: Self::Wit, #state: &mut PluginHostState) -> wasmtime::Result<()> {
                #(#takes)*
                #lookup
                *self = Self { #(#decode,)* #(#kept),* };
                Ok(())
            }
        }
    } else {
        if !reconstruct {
            return Err(format!("{} cannot reconstruct the event", event.record));
        }
        quote! {
            fn from_wasm_event(data: Self::Wit, #state: &mut PluginHostState) -> wasmtime::Result<Self> {
                #(#takes)*
                #lookup
                Ok(Self { #(#decode),* })
            }
        }
    };
    let apply = if selective {
        // Evaluate every fallible conversion before changing any field.
        let (names, values): (Vec<_>, Vec<_>) = assignments.into_iter().unzip();
        let state = if updates.is_empty() {
            quote!(_state)
        } else {
            quote!(state)
        };
        quote! {
            fn apply_wasm_event(&mut self, data: Self::Wit, #state: &mut PluginHostState) -> wasmtime::Result<()> {
                #(#updates)*
                (#(self.#names,)*) = (#(#values,)*);
                #retarget
                Ok(())
            }
        }
    } else {
        quote!()
    };
    let mut extensions = Vec::new();
    for extension in &event.extensions {
        let record = format_ident!("{}", extension.name.to_upper_camel_case());
        let mut ext_allocations = Vec::new();
        let mut ext_handles = Vec::new();
        let mut ext_takes = Vec::new();
        let mut ext_cleanups = Vec::new();
        let mut encode = Vec::new();
        let mut names = Vec::new();
        let mut values = Vec::new();
        for field in &extension.fields {
            let core = format_ident!("{}", field.sources[0]);
            let wire = format_ident!("{}", field.name.to_snake_case());
            let value = quote!(self.#core);
            let input = quote!(data.#wire);
            match value_conversion(event, field, &value, &input)? {
                Value::Both(outgoing, incoming) => {
                    encode.push(quote!(#wire: #outgoing));
                    if field.writable {
                        names.push(core);
                        values.push(incoming);
                    }
                }
                Value::Resource => {
                    let Some((allocate, _)) = resource(&field.conversion, value, input) else {
                        return Err(format!(
                            "{}: unsupported extension resource for {}: {:?}",
                            extension.name, field.name, field.conversion
                        ));
                    };
                    let handle = format_ident!("handle_{}", wire);
                    let add = if ext_handles.is_empty() {
                        quote!(#allocate?)
                    } else {
                        quote! {
                            match #allocate {
                                Ok(handle) => handle,
                                Err(error) => {
                                    #(#ext_handles.cleanup_event(state);)*
                                    return Err(error);
                                }
                            }
                        }
                    };
                    ext_allocations.push(quote!(let #handle = #add;));
                    ext_handles.push(handle.clone());
                    if field.writable {
                        let take_expr = match &field.conversion {
                            Conversion::SharedItemStack => {
                                quote!(enchantment::take_item(state, data.#wire))
                            }
                            Conversion::Option(inner) if **inner == Conversion::SharedItemStack => {
                                quote!(
                                    data.#wire
                                        .map(|handle| enchantment::take_item(state, handle))
                                        .transpose()
                                )
                            }
                            _ => {
                                return Err(format!(
                                    "{}: writable extension resource unsupported for {}: {:?}",
                                    extension.name, field.name, field.conversion
                                ));
                            }
                        };
                        ext_takes.push(quote!(let #handle = #take_expr;));
                        names.push(core);
                        values.push(quote!(#handle?));
                    } else {
                        ext_cleanups.push(quote!(data.#wire.cleanup_event(state);));
                    }
                    encode.push(quote!(#wire: #handle));
                }
                _ => {
                    return Err(format!(
                        "{}: extension field {} needs a plain two-way conversion",
                        extension.name, field.name
                    ));
                }
            }
        }
        let writable = !names.is_empty();
        let ext_state = if ext_handles.is_empty() {
            quote!(_state)
        } else {
            quote!(state)
        };
        let data = if names.is_empty() && ext_cleanups.is_empty() && ext_takes.is_empty() {
            quote!(_data)
        } else {
            quote!(data)
        };
        extensions.push(quote! {
            impl EventExtension<pumpkin::plugin::event::#record> for #payload {
                const WRITABLE: bool = #writable;
                fn to_wasm_extension(&self, #ext_state: &mut PluginHostState) -> wasmtime::Result<pumpkin::plugin::event::#record> {
                    #(#ext_allocations)*
                    Ok(pumpkin::plugin::event::#record { #(#encode),* })
                }
                fn apply_wasm_extension(&mut self, #data: pumpkin::plugin::event::#record, #ext_state: &mut PluginHostState) -> wasmtime::Result<()> {
                    #(#ext_takes)*
                    #(#ext_cleanups)*
                    (#(self.#names,)*) = (#(#values,)*);
                    Ok(())
                }
            }
        });
    }
    Ok(quote! {
        #(#extensions)*
        impl ToFromWasmEvent for #payload {
            type Wit = pumpkin::plugin::event::#record;
            fn to_wasm_event(&self, #state: &mut PluginHostState) -> wasmtime::Result<Self::Wit> {
                #(#allocations)*
                Ok(Self::Wit { #(#encode),* })
            }
            #from
            #apply
        }
    }
    .to_string())
}
