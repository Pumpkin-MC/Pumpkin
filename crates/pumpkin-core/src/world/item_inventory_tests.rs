use std::sync::{Arc, Mutex, PoisonError, atomic::AtomicBool, atomic::Ordering};

use pumpkin_data::{
    entity::EntityType, game_event::GameEvent, item::Item, item_stack::ItemStack,
    packet::CURRENT_MC_VERSION,
};
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_protocol::{packet::MultiVersionJavaPacket, ser::NetworkReadExt};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::ChunkData;

use crate::{
    entity::{Entity, EntityBase, passive::pig::PigEntity, player::Player},
    plugin::{
        BoxFuture, EventPriority, EventRwHandler,
        api::events::world::generic_game::GenericGameEvent, server::packet::PacketSentEvent,
    },
    server::Server,
};

use super::World;
use super::boat_vehicle_tests::{java_equipment_watcher, mob_offhand, read_equipment_updates};
use super::vehicle_tests::java_writer_fence;

pub(super) use super::vehicle_tests::{
    BedrockQueue, CENTER, TestResult, bedrock_rider as bedrock_player, java_rider as java_player,
    vehicle_world as inventory_world,
};

fn attach_personal_screen(player: &Arc<Player>) {
    let sync = player.screen_handler_sync_handler.clone();
    sync.store_player(player.clone());
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour_mut()
        .sync_handler = Some(sync);
}

fn attach_armored_screen(player: &Arc<Player>, chestplate: &ItemStack) {
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_slot(6)
        .set_stack(chestplate.clone());
    attach_personal_screen(player);
}

fn attach_chest(player: &Arc<Player>, cursor: ItemStack) {
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3, inventory::SimpleInventory,
    };
    let mut chest = create_generic_9x3(
        1,
        player.inventory(),
        Arc::new(SimpleInventory::new(27)),
        player.as_ref(),
    );
    chest.get_behaviour_mut().sync_handler = Some(player.screen_handler_sync_handler.clone());
    *chest
        .get_behaviour()
        .cursor_stack
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = cursor;
    *player
        .current_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = Arc::new(Mutex::new(chest));
}

fn prepare_bedrock_chest(player: &Arc<Player>) -> (ItemStack, ItemStack) {
    let cursor = ItemStack::new(1, &Item::DIAMOND);
    let stick = ItemStack::new(1, &Item::STICK);
    attach_personal_screen(player);
    attach_chest(player, cursor.clone());
    player.inventory().set_held_item(stick.clone());
    (stick, cursor)
}

fn main_hand_use(sequence: i32) -> pumpkin_protocol::java::server::play::SUseItem {
    pumpkin_protocol::java::server::play::SUseItem {
        hand: 0.into(),
        sequence: sequence.into(),
        yaw: 0.0,
        pitch: 0.0,
    }
}

#[derive(Default)]
struct BedrockUseMetadata {
    flags: Option<i64>,
    flags_two: Option<i64>,
}

fn read_bedrock_use_metadata(
    packets: &mut BedrockQueue,
    actor_id: i32,
) -> Result<BedrockUseMetadata, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
        codec::{var_int::VarInt, var_long::VarLong, var_uint::VarUInt, var_ulong::VarULong},
        packet::Packet,
        serial::PacketRead,
    };

    let mut metadata = BedrockUseMetadata::default();
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut data = payload.as_ref();
        if i32::from(id) != CSetActorData::PACKET_ID
            || VarULong::read(&mut data)?.0 != actor_id as u64
        {
            continue;
        }
        let count = VarUInt::read(&mut data)?.0;
        for _ in 0..count {
            let key = VarUInt::read(&mut data)?.0;
            let kind = VarUInt::read(&mut data)?.0;
            assert_eq!(u32::from(u8::read(&mut data)?), kind);
            match (key, kind) {
                (entity_data_key::FLAGS, 7) => metadata.flags = Some(VarLong::read(&mut data)?.0),
                (entity_data_key::FLAGS_TWO, 7) => {
                    metadata.flags_two = Some(VarLong::read(&mut data)?.0);
                }
                (_, 0) => {
                    u8::read(&mut data)?;
                }
                (_, 2) => {
                    VarInt::read(&mut data)?;
                }
                (_, 3) => {
                    f32::read(&mut data)?;
                }
                (_, 4) => {
                    String::read(&mut data)?;
                }
                (_, 7) => {
                    VarLong::read(&mut data)?;
                }
                _ => {
                    return Err(
                        format!("Unexpected Bedrock metadata type {kind} for key {key}").into(),
                    );
                }
            }
        }
    }
    Ok(metadata)
}

#[derive(Clone, Copy)]
enum ShieldBreakReplacement {
    Sword,
    SwordDuringClear,
    SwordDuringAttribute,
    Bow,
    RestartOnClear,
    RestartAtFinish,
    Shield(pumpkin_util::Hand),
}

struct ReplaceOnShieldBreak {
    pig: Arc<PigEntity>,
    replacement: ShieldBreakReplacement,
    called: AtomicBool,
    equipment_packets: std::sync::atomic::AtomicU8,
    damage_done: tokio::sync::Notify,
}

impl ReplaceOnShieldBreak {
    fn assert_replacement(&self) {
        use crate::entity::mob::Mob;
        use pumpkin_data::{attributes::Attributes, data_component_impl::EquipmentSlot};

        let living = &self.pig.get_mob_entity().living_entity;
        assert!(self.called.load(Ordering::Relaxed));
        match self.replacement {
            ShieldBreakReplacement::Sword
            | ShieldBreakReplacement::SwordDuringClear
            | ShieldBreakReplacement::SwordDuringAttribute => {
                let active_slot = living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&EquipmentSlot::MAIN_HAND);
                let attack_damage = living.get_attribute_value(&Attributes::ATTACK_DAMAGE);
                let base_damage = living.get_attribute_base(&Attributes::ATTACK_DAMAGE);
                assert_eq!(active_slot.item, &Item::DIAMOND_SWORD);
                assert!(attack_damage > base_damage);
                assert!(!living.is_blocking());
                assert_eq!(self.equipment_packets.load(Ordering::Relaxed), 2);
            }
            ShieldBreakReplacement::Shield(hand) => {
                let equipment = living
                    .entity_equipment
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let slot = shield_test_slot(hand);
                assert_eq!(equipment.get(&slot).item, &Item::SHIELD);
                if hand == pumpkin_util::Hand::Left {
                    assert!(equipment.get(&EquipmentSlot::MAIN_HAND).is_empty());
                }
                drop(equipment);
                assert!(living.is_blocking());
                assert_eq!(
                    *living
                        .active_hand
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner),
                    Some(hand)
                );
            }
            ShieldBreakReplacement::Bow => {
                assert!(!living.is_blocking());
                assert_eq!(
                    *living
                        .active_hand
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner),
                    Some(pumpkin_util::Hand::Right)
                );
            }
            ShieldBreakReplacement::RestartOnClear | ShieldBreakReplacement::RestartAtFinish => {
                assert!(living.is_blocking());
            }
        }
    }
}

fn shield_test_slot(hand: pumpkin_util::Hand) -> pumpkin_data::data_component_impl::EquipmentSlot {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    match hand {
        pumpkin_util::Hand::Left => EquipmentSlot::OFF_HAND,
        pumpkin_util::Hand::Right => EquipmentSlot::MAIN_HAND,
    }
}

impl ReplaceOnShieldBreak {
    fn append_attribute_extra(event: &mut PacketSentEvent, actor_id: i32) {
        use pumpkin_protocol::java::client::play::CUpdateAttributes;
        let properties = [
            (pumpkin_data::attributes::Attributes::ATTACK_SPEED, 77.0),
            (pumpkin_data::attributes::Attributes::MOVEMENT_SPEED, 0.75),
        ]
        .into_iter()
        .map(|(attribute, value)| {
            pumpkin_protocol::java::client::play::Property::new(
                i32::from(attribute.id).into(),
                value,
                Vec::new(),
            )
        })
        .collect();
        let extra = CUpdateAttributes::new(actor_id.into(), properties);
        let mut payload = Vec::new();
        assert!(
            pumpkin_protocol::ClientPacket::write_packet_data(
                &extra,
                &mut payload,
                &CURRENT_MC_VERSION
            )
            .is_ok()
        );
        event.extra_packets.push((event.packet_id, payload.into()));
    }

    fn replace_shield_from_break_status(&self) {
        use crate::entity::mob::Mob;
        use pumpkin_data::data_component_impl::EquipmentSlot;

        let mob = self.pig.get_mob_entity();
        match self.replacement {
            ShieldBreakReplacement::Sword => {
                mob.set_item_slot(
                    &EquipmentSlot::MAIN_HAND,
                    ItemStack::new(1, &Item::DIAMOND_SWORD),
                );
            }
            ShieldBreakReplacement::Shield(hand) => {
                let shield = ItemStack::new(1, &Item::SHIELD);
                mob.set_item_slot(&shield_test_slot(hand), shield.clone());
                let use_time = shield.get_max_use_time() - 20;
                mob.living_entity.set_active_hand(hand, shield, use_time);
            }
            ShieldBreakReplacement::Bow => {
                let bow = ItemStack::new(1, &Item::BOW);
                mob.set_item_slot(&EquipmentSlot::MAIN_HAND, bow.clone());
                let duration = bow.get_max_use_time();
                mob.living_entity
                    .set_active_hand(pumpkin_util::Hand::Right, bow, duration);
            }
            ShieldBreakReplacement::SwordDuringClear
            | ShieldBreakReplacement::SwordDuringAttribute
            | ShieldBreakReplacement::RestartOnClear
            | ShieldBreakReplacement::RestartAtFinish => {}
        }
    }
}

impl EventRwHandler<PacketSentEvent> for ReplaceOnShieldBreak {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::mob::Mob;
        use pumpkin_data::data_component_impl::EquipmentSlot;
        use pumpkin_protocol::java::client::play::{
            CEntityStatus, CSetEquipment, CUpdateAttributes,
        };

        use pumpkin_protocol::ServerPacket;
        Box::pin(async move {
            if event.player.client.java().is_none() {
                return;
            }
            let rider = self.pig.get_entity();
            let mob = self.pig.get_mob_entity();
            if matches!(
                self.replacement,
                ShieldBreakReplacement::SwordDuringAttribute
            ) && event.packet_id == CUpdateAttributes::to_id(CURRENT_MC_VERSION)
                && self.called.load(Ordering::Relaxed)
                && CUpdateAttributes::read(&mut event.payload.as_ref(), &CURRENT_MC_VERSION)
                    .is_ok_and(|packet| {
                        packet.entity_id.0 == rider.entity_id
                            && packet.properties.iter().any(|property| {
                                property.id.0
                                    == i32::from(
                                        pumpkin_data::attributes::Attributes::ATTACK_SPEED.id,
                                    )
                            })
                    })
                && self.equipment_packets.fetch_add(1, Ordering::Relaxed) == 0
            {
                mob.set_item_slot(
                    &EquipmentSlot::MAIN_HAND,
                    ItemStack::new(1, &Item::DIAMOND_SWORD),
                );
                Self::append_attribute_extra(event, rider.entity_id);
            }
            if event.packet_id == CSetEquipment::to_id(CURRENT_MC_VERSION)
                && self.called.load(Ordering::Relaxed)
                && event
                    .payload
                    .as_ref()
                    .get_var_int()
                    .is_ok_and(|id| id.0 == rider.entity_id)
            {
                if matches!(
                    self.replacement,
                    ShieldBreakReplacement::SwordDuringAttribute
                ) {
                    return;
                }
                let previous = self.equipment_packets.fetch_add(1, Ordering::Relaxed);
                if matches!(self.replacement, ShieldBreakReplacement::SwordDuringClear)
                    && previous == 0
                {
                    mob.set_item_slot(
                        &EquipmentSlot::MAIN_HAND,
                        ItemStack::new(1, &Item::DIAMOND_SWORD),
                    );
                }
                return;
            }
            if event.packet_id == CEntityStatus::to_id(CURRENT_MC_VERSION)
                && event
                    .payload
                    .get(..4)
                    .is_some_and(|id| id == rider.entity_id.to_be_bytes())
                && event.payload.get(4)
                    == Some(
                        &(crate::entity::equipment_break_status(&EquipmentSlot::MAIN_HAND) as u8),
                    )
                && !self.called.swap(true, Ordering::Relaxed)
            {
                // Keep the clear and its replacement in a deterministic FIFO order.
                self.damage_done.notified().await;
                assert!(mob.living_entity.entity_equipment.try_lock().is_ok());
                self.replace_shield_from_break_status();
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shield_break_observer_can_replace_the_active_item() -> TestResult {
    use pumpkin_util::Hand;
    for replacement in [
        ShieldBreakReplacement::Sword,
        ShieldBreakReplacement::SwordDuringClear,
        ShieldBreakReplacement::SwordDuringAttribute,
        ShieldBreakReplacement::Bow,
        ShieldBreakReplacement::RestartOnClear,
        ShieldBreakReplacement::RestartAtFinish,
        ShieldBreakReplacement::Shield(Hand::Left),
        ShieldBreakReplacement::Shield(Hand::Right),
    ] {
        assert_shield_break_replacement(replacement).await?;
    }
    Ok(())
}

async fn assert_shield_break_replacement(replacement: ShieldBreakReplacement) -> TestResult {
    use crate::entity::mob::Mob;
    use pumpkin_data::damage::DamageType;
    use pumpkin_protocol::java::client::play::CKeepAlive;
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (watcher, peer) = java_equipment_watcher(&server, &world)?;
    watcher
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(Vector2::new(0, 0));
    let client = watcher.client.java().ok_or("Java watcher")?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(pig.clone());
    let living = &pig.get_mob_entity().living_entity;
    let shield = test_breaking_shield(&pig, replacement)?;
    let elapsed = shield.get_max_use_time() - 20;
    let flags_check = if matches!(
        replacement,
        ShieldBreakReplacement::Bow
            | ShieldBreakReplacement::RestartOnClear
            | ShieldBreakReplacement::RestartAtFinish
    ) {
        Some(watch_shield_use_flags(&server, &world, &pig, replacement).await?)
    } else {
        None
    };
    living.set_active_hand(Hand::Right, shield, elapsed);
    assert!(living.is_blocking());
    if matches!(replacement, ShieldBreakReplacement::SwordDuringAttribute) {
        assert!(client.try_send_packet(&CKeepAlive::new(72)));
    }
    let observer = Arc::new(ReplaceOnShieldBreak {
        pig: pig.clone(),
        replacement,
        called: AtomicBool::new(false),
        equipment_packets: std::sync::atomic::AtomicU8::new(0),
        damage_done: tokio::sync::Notify::new(),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    living.damage_with_context(
        pig.as_ref(),
        10.0,
        DamageType::MOB_ATTACK,
        Some(CENTER.add_raw(0.0, 0.0, 1.0)),
        None,
        None,
    );
    observer.damage_done.notify_one();
    // The status listener can enqueue one more round of equipment and attribute updates.
    java_writer_fence(client).await?;
    java_writer_fence(client).await?;
    if matches!(replacement, ShieldBreakReplacement::SwordDuringAttribute) {
        use pumpkin_data::attributes::Attributes;
        assert!(observer.called.load(Ordering::Relaxed));
        let speed = living.get_attribute_value(&Attributes::ATTACK_SPEED);
        let cleared_speed = living.get_attribute_base(&Attributes::ATTACK_SPEED);
        assert!(speed < cleared_speed);
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (attack, movement) = read_attribute_updates(peer, pig.get_entity().entity_id).await?;
        assert_eq!(
            attack.last().map(|value| value.to_bits()),
            Some(speed.to_bits())
        );
        // A superseded attribute is filtered even inside a plugin's extra packet.
        assert!(
            attack
                .iter()
                .all(|value| value.to_bits() == speed.to_bits())
        );
        assert_eq!(movement, Some(0.75));
        world.level.shutdown().await;
        return Ok(());
    }
    observer.assert_replacement();
    if let Some((restart, mut packets)) = flags_check {
        restart.assert_outcome(&mut packets, elapsed)?;
    }
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    assert_shield_replacement_packets(peer, pig.get_entity().entity_id, replacement).await?;
    world.level.shutdown().await;
    Ok(())
}

fn test_breaking_shield(
    pig: &PigEntity,
    replacement: ShieldBreakReplacement,
) -> Result<ItemStack, Box<dyn std::error::Error>> {
    use crate::entity::mob::Mob;
    use pumpkin_data::data_component_impl::{AttributeModifiersImpl, EquipmentSlot};

    let mob = pig.get_mob_entity();
    let mut shield = ItemStack::new(1, &Item::SHIELD);
    shield.set_damage(shield.get_max_damage().ok_or("no durability")? - 1);
    if matches!(replacement, ShieldBreakReplacement::SwordDuringAttribute) {
        let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        shield.set_data_component(
            sword
                .get_data_component::<AttributeModifiersImpl>()
                .ok_or("sword modifiers")?
                .clone(),
        );
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, shield.clone());
    } else {
        mob.living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .put(&EquipmentSlot::MAIN_HAND, shield.clone());
    }
    Ok(shield)
}

async fn assert_shield_replacement_packets(
    peer: tokio::io::DuplexStream,
    actor_id: i32,
    replacement: ShieldBreakReplacement,
) -> TestResult {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    use pumpkin_util::Hand;

    let (equipment, _) = read_equipment_updates(peer, actor_id).await?;
    let main = EquipmentSlot::MAIN_HAND.discriminant();
    let off = EquipmentSlot::OFF_HAND.discriminant();
    let expected = match replacement {
        ShieldBreakReplacement::Sword
        | ShieldBreakReplacement::SwordDuringClear
        | ShieldBreakReplacement::SwordDuringAttribute => {
            vec![(main, None), (main, Some(&Item::DIAMOND_SWORD))]
        }
        ShieldBreakReplacement::Bow => vec![(main, None), (main, Some(&Item::BOW))],
        ShieldBreakReplacement::RestartOnClear
        | ShieldBreakReplacement::RestartAtFinish
        | ShieldBreakReplacement::Shield(Hand::Left) => {
            vec![(main, None), (off, Some(&Item::SHIELD))]
        }
        ShieldBreakReplacement::Shield(Hand::Right) => {
            vec![(main, None), (main, Some(&Item::SHIELD))]
        }
    };
    let items = equipment
        .iter()
        .map(|(slot, stack)| (*slot, (!stack.is_empty()).then_some(stack.item)))
        .collect::<Vec<_>>();
    assert_eq!(items, expected);
    Ok(())
}

async fn read_java_packets_through_marker(
    decoder: &mut pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder<
        tokio::io::BufReader<tokio::io::DuplexStream>,
    >,
    version: pumpkin_util::version::JavaMinecraftVersion,
    marker: i64,
) -> Result<Vec<pumpkin_protocol::RawPacket>, Box<dyn std::error::Error>> {
    use pumpkin_protocol::java::client::play::CKeepAlive;

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut packets = Vec::new();
        loop {
            let packet = decoder.get_raw_packet().await?;
            if packet.id == CKeepAlive::to_id(version) {
                let value = packet.payload.as_ref().get_i64_be()?;
                if value == i64::MIN {
                    continue;
                }
                assert_eq!(value, marker);
                return Ok(packets);
            }
            packets.push(packet);
        }
    })
    .await?
}

async fn read_attribute_updates(
    peer: tokio::io::DuplexStream,
    actor_id: i32,
) -> Result<(Vec<f64>, Option<f64>), Box<dyn std::error::Error>> {
    use pumpkin_data::attributes::Attributes;
    use pumpkin_protocol::{
        ServerPacket,
        java::{client::play::CUpdateAttributes, packet_decoder::TCPNetworkDecoder},
    };

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 72).await?;
    let mut speed = Vec::new();
    let mut movement = None;
    for packet in read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73).await? {
        if packet.id != CUpdateAttributes::to_id(CURRENT_MC_VERSION) {
            continue;
        }
        let packet = CUpdateAttributes::read(&mut packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
        if packet.entity_id.0 != actor_id {
            continue;
        }
        for property in packet.properties {
            if property.id.0 == i32::from(Attributes::MOVEMENT_SPEED.id) {
                movement = Some(property.value);
            }
            if property.id.0 == i32::from(Attributes::ATTACK_SPEED.id) {
                speed.push(
                    property.value
                        + property
                            .modifiers
                            .iter()
                            .map(|modifier| modifier.amount)
                            .sum::<f64>(),
                );
            }
        }
    }
    Ok((speed, movement))
}

struct ObserveShieldUse {
    pig: Arc<PigEntity>,
    replacement: ShieldBreakReplacement,
    start: Mutex<Option<(Option<pumpkin_util::Hand>, i32, bool)>>,
    restarted: AtomicBool,
    finish: Mutex<Option<(Option<pumpkin_util::Hand>, i32, bool)>>,
}

impl ObserveShieldUse {
    const SUCCESSOR_DURATION: i32 = 71_927;
    const SUCCESSOR_DAMAGE: i32 = 7;
    fn assert_outcome(&self, packets: &mut BedrockQueue, elapsed: i32) -> TestResult {
        use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::{
            BLOCKING, USING_ITEM,
        };
        use pumpkin_util::Hand;
        let restart = !matches!(self.replacement, ShieldBreakReplacement::Bow);
        let metadata = read_bedrock_use_metadata(packets, self.pig.get_entity().entity_id)?;
        assert_ne!(
            metadata.flags.ok_or("Missing use flags")? & (1i64 << USING_ITEM),
            0
        );
        assert_eq!(
            metadata.flags_two.ok_or("Missing blocking flags")? & (1i64 << (BLOCKING - 64)) != 0,
            restart,
        );
        assert_eq!(self.restarted.load(Ordering::Relaxed), restart);
        let finish = *self.finish.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(finish, Some((Some(Hand::Right), elapsed, false)));
        assert_eq!(
            *self.start.lock().unwrap_or_else(PoisonError::into_inner),
            Some((Some(Hand::Right), elapsed, true)),
        );
        if restart {
            use crate::entity::mob::Mob;
            let living = &self.pig.get_mob_entity().living_entity;
            assert_eq!(
                *living
                    .active_hand
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner),
                Some(Hand::Left)
            );
            assert_ne!(elapsed, Self::SUCCESSOR_DURATION);
            assert_eq!(
                living.item_use_time.load(Ordering::Relaxed),
                Self::SUCCESSOR_DURATION
            );
            let off = mob_offhand(living);
            assert_eq!(off.get_damage(), Self::SUCCESSOR_DAMAGE);
            let active = living
                .item_in_use
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            assert!(active.as_ref().is_some_and(|stack| stack.are_equal(&off)));
        }
        Ok(())
    }

    fn restart_shield_use(&self) {
        use crate::entity::mob::Mob;
        use pumpkin_data::data_component_impl::EquipmentSlot;
        let mob = self.pig.get_mob_entity();
        let mut shield = ItemStack::new(1, &Item::SHIELD);
        shield.set_damage(Self::SUCCESSOR_DAMAGE);
        mob.set_item_slot(&EquipmentSlot::OFF_HAND, shield.clone());
        mob.living_entity.set_active_hand(
            pumpkin_util::Hand::Left,
            shield,
            Self::SUCCESSOR_DURATION,
        );
    }
}

impl EventRwHandler<GenericGameEvent> for ObserveShieldUse {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::mob::Mob;
        use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::USING_ITEM;
        Box::pin(async move {
            let start = event.event_key == GameEvent::ItemInteractStart.name();
            if start || event.event_key == GameEvent::ItemInteractFinish.name() {
                let living = &self.pig.get_mob_entity().living_entity;
                let hand = *living
                    .active_hand
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let using =
                    living.entity.bedrock_flags.load(Ordering::Relaxed) & (1i64 << USING_ITEM) != 0;
                let state = (hand, living.item_use_time.load(Ordering::Relaxed), using);
                if start {
                    self.start
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get_or_insert(state);
                } else {
                    assert!(
                        living
                            .item_in_use
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .is_some()
                    );
                    *self.finish.lock().unwrap_or_else(PoisonError::into_inner) = Some(state);
                    if matches!(self.replacement, ShieldBreakReplacement::RestartAtFinish)
                        && !self.restarted.swap(true, Ordering::Relaxed)
                    {
                        self.restart_shield_use();
                    }
                }
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for ObserveShieldUse {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::mob::Mob;
        use pumpkin_protocol::{
            bedrock::client::set_actor_data::{CSetActorData, entity_data_key},
            codec::var_ulong::VarULong,
            packet::Packet,
        };
        Box::pin(async move {
            let mob = self.pig.get_mob_entity();
            let living = &mob.living_entity;
            if matches!(self.replacement, ShieldBreakReplacement::RestartOnClear)
                && event.player.client.bedrock().is_some()
                && event.packet_id == CSetActorData::PACKET_ID
                && !living.is_auto_spin_attack()
                && living.item_use_time.load(Ordering::Relaxed) == 0
                && CSetActorData::updates_key(
                    &event.payload,
                    VarULong(self.pig.get_entity().entity_id as u64),
                    pumpkin_world::CURRENT_BEDROCK_MC_PROTOCOL,
                    entity_data_key::FLAGS,
                )
                .unwrap_or(false)
                && !self.restarted.swap(true, Ordering::Relaxed)
            {
                self.restart_shield_use();
            }
        })
    }
}

async fn watch_shield_use_flags(
    server: &Arc<Server>,
    world: &Arc<World>,
    pig: &Arc<PigEntity>,
    replacement: ShieldBreakReplacement,
) -> Result<(Arc<ObserveShieldUse>, BedrockQueue), Box<dyn std::error::Error>> {
    let (viewer, mut packets) = bedrock_player(server, world, "ShieldViewer").await?;
    viewer
        .chunk_sender
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .mark_sent_out_of_band(Vector2::new(0, 0));
    let tracked = world
        .entity_tracker
        .get_tracked_entity(pig.get_entity().entity_id)
        .ok_or("tracker")?;
    tracked.update_player(&viewer, world);
    assert!(tracked.is_seen_by(&viewer.gameprofile.id));
    while packets.try_recv().is_ok() {}
    let observer = Arc::new(ObserveShieldUse {
        pig: pig.clone(),
        replacement,
        start: Mutex::new(None),
        restarted: AtomicBool::new(false),
        finish: Mutex::new(None),
    });
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    Ok((observer, packets))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_riptide_stop_keeps_item_use_started_by_its_observer() -> TestResult {
    use crate::entity::mob::Mob;
    use pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::{
        BLOCKING, DAMAGE_NEARBY_MOBS, USING_ITEM,
    };
    let directory = tempfile::tempdir()?;
    let (server, world) = inventory_world(&directory).await?;
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(pig.clone());
    let living = &pig.get_mob_entity().living_entity;
    let (observer, mut packets) = watch_shield_use_flags(
        &server,
        &world,
        &pig,
        ShieldBreakReplacement::RestartOnClear,
    )
    .await?;

    living.start_auto_spin_attack(20, 1.0, ItemStack::new(1, &Item::TRIDENT), None);
    assert!(living.is_auto_spin_attack());
    let start = read_bedrock_use_metadata(&mut packets, pig.get_entity().entity_id)?;
    assert_ne!(
        start.flags.ok_or("Missing Riptide start flags")? & (1 << DAMAGE_NEARBY_MOBS),
        0
    );
    assert!(!observer.restarted.load(Ordering::Relaxed));

    living.stop_auto_spin_attack();

    assert!(observer.restarted.load(Ordering::Relaxed));
    assert!(!living.is_auto_spin_attack());
    assert!(living.is_blocking());
    let metadata = read_bedrock_use_metadata(&mut packets, pig.get_entity().entity_id)?;
    assert_eq!(
        metadata.flags.ok_or("Missing use flags")?
            & ((1 << USING_ITEM) | (1 << DAMAGE_NEARBY_MOBS)),
        1 << USING_ITEM,
    );
    assert_ne!(
        metadata.flags_two.ok_or("Missing blocking flags")? & (1 << (BLOCKING - 64)),
        0
    );
    world.level.shutdown().await;
    Ok(())
}

struct ReplacePlayerItemUse {
    player: Arc<Player>,
    trigger: GameEvent,
    calls: std::sync::atomic::AtomicU32,
    replace: bool,
}

impl EventRwHandler<GenericGameEvent> for ReplacePlayerItemUse {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.event_key == self.trigger.name()
                && self.calls.fetch_add(1, Ordering::Relaxed) == 0
                && self.replace
            {
                self.start_successor();
            }
        })
    }
}

impl ReplacePlayerItemUse {
    fn start_successor(&self) {
        use pumpkin_util::Hand;

        let mut shield = ItemStack::new(1, &Item::SHIELD);
        shield.set_damage(7);
        self.player
            .inventory()
            .set_stack_in_hand(Hand::Left, shield.clone());
        self.player
            .living_entity
            .set_active_hand(Hand::Left, shield, 61_200);
    }

    fn assert_successor(&self) {
        use pumpkin_util::Hand;
        let living = &self.player.living_entity;
        let equipped = self.player.inventory().get_stack_in_hand(Hand::Left);
        assert_eq!(equipped.get_damage(), 7);
        assert_eq!(living.item_use_time.load(Ordering::Relaxed), 61_200);
        assert_eq!(
            *living
                .active_hand
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            Some(Hand::Left)
        );
        assert!(
            living
                .item_in_use
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .as_ref()
                .is_some_and(|stack| stack.are_equal(&equipped))
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_shield_input_starts_only_once_and_preserves_a_listener_successor() -> TestResult {
    use pumpkin_data::data_component_impl::BlocksAttacksImpl;
    for (item, replace) in [
        (&Item::SHIELD, false),
        (&Item::SHIELD, true),
        (&Item::STICK, false),
        (&Item::DIAMOND_SWORD, false),
        (&Item::POWDER_SNOW_BUCKET, false),
        (&Item::IRON_SPEAR, false),
    ] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, _peer) = java_equipment_watcher(&server, &world)?;
        let mut stack = ItemStack::new(1, item);
        if item != &Item::SHIELD {
            stack.set_data_component(BlocksAttacksImpl::DEFAULT);
        }
        player.inventory().set_held_item(stack);
        let observer = Arc::new(ReplacePlayerItemUse {
            player: player.clone(),
            trigger: GameEvent::ItemInteractStart,
            calls: std::sync::atomic::AtomicU32::new(0),
            replace,
        });
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        let client = player.client.java().ok_or("Java client")?;
        for sequence in 1..=2 {
            client.handle_use_item(&player, &main_hand_use(sequence), &server);
        }
        let expected_vibrations = if replace {
            2
        } else {
            u32::from(item != &Item::IRON_SPEAR)
        };
        assert_eq!(
            observer.calls.load(Ordering::Relaxed),
            expected_vibrations,
            "{}",
            item.registry_key
        );
        if replace {
            observer.assert_successor();
        } else {
            assert!(player.living_entity.item_use_time.load(Ordering::Relaxed) > 0);
            assert!(
                player
                    .living_entity
                    .item_in_use
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .is_some_and(|active| active.item == item)
            );
            let blocking =
                pumpkin_protocol::bedrock::client::set_actor_data::entity_data_flag::BLOCKING;
            assert_ne!(
                player
                    .get_entity()
                    .bedrock_flags_two
                    .load(Ordering::Relaxed)
                    & (1 << (blocking - 64)),
                0
            );
        }
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_shield_input_replaces_the_use_for_a_discarded_shield() -> TestResult {
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let old = ItemStack::new(1, &Item::SHIELD);
    let replacement = ItemStack::new(1, &Item::SHIELD);
    assert_ne!(replacement.uid, old.uid);
    player.inventory().set_held_item(old.clone());
    player.living_entity.set_active_hand(Hand::Right, old, 60);
    player.inventory().set_held_item(replacement.clone());
    player
        .client
        .java()
        .ok_or("Java client")?
        .handle_use_item(&player, &main_hand_use(1), &server);
    let active_uid = player
        .living_entity
        .item_in_use
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .map(|stack| stack.uid);
    assert_eq!(active_uid, Some(replacement.uid));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn release_packets_keep_the_use_started_by_the_crossbow_finish_listener() -> TestResult {
    use pumpkin_data::data_component_impl::ChargedProjectilesImpl;
    use pumpkin_protocol::bedrock::server::inventory_transaction::{
        HandSlot, ReleaseItemTransactionData, SInventoryTransaction, TransactionData,
    };
    use pumpkin_util::Hand;

    for (bedrock, replaced_slot) in [(false, false), (true, false), (false, true), (true, true)] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, _java_peer, _bedrock_queue) = if bedrock {
            let (player, queue) = bedrock_player(&server, &world, "CrossbowUser").await?;
            (player, None, Some(queue))
        } else {
            let (player, peer) = java_equipment_watcher(&server, &world)?;
            (player, Some(peer), None)
        };
        let crossbow = ItemStack::new(1, &Item::CROSSBOW);
        player.inventory().set_held_item(crossbow.clone());
        player.living_entity.set_active_hand(
            Hand::Right,
            crossbow,
            if replaced_slot { 71_950 } else { 72_000 },
        );
        if replaced_slot {
            player
                .inventory()
                .set_stack_in_hand(Hand::Right, ItemStack::new(1, &Item::STICK));
            player
                .inventory()
                .set_stack_in_hand(Hand::Left, ItemStack::new(3, &Item::ARROW));
        }
        let observer = Arc::new(ReplacePlayerItemUse {
            player: player.clone(),
            trigger: GameEvent::ItemInteractFinish,
            calls: std::sync::atomic::AtomicU32::new(0),
            replace: !replaced_slot,
        });
        server
            .plugin_manager
            .register_blocking::<GenericGameEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        if player.client.java().is_some() {
            send_java_item_release(&player, &server)?;
        } else {
            let client = player.client.bedrock().ok_or("Bedrock client")?;
            client.handle_inventory_action(
                &player,
                SInventoryTransaction {
                    legacy_request_id: 0.into(),
                    legacy_set_item_slots: Vec::new(),
                    has_value: false,
                    actions: Vec::new(),
                    transaction_type: 4u32.into(),
                    transaction_data: TransactionData::ReleaseItem(ReleaseItemTransactionData {
                        action_type: 0.into(),
                        hot_bar_slot: 0.into(),
                        item_in_hand:
                            pumpkin_protocol::bedrock::network_item::NetworkItemDescriptor::default(
                            ),
                        head_position: Vector3::default(),
                        hand: HandSlot::Mainhand,
                    }),
                },
            );
        }
        assert_eq!(observer.calls.load(Ordering::Relaxed), 1);
        if replaced_slot {
            let held = player.inventory().get_stack_in_hand(Hand::Right);
            assert_eq!(held.item, &Item::STICK);
            assert!(
                held.get_data_component::<ChargedProjectilesImpl>()
                    .is_none()
            );
            assert_eq!(
                player.inventory().get_stack_in_hand(Hand::Left).item_count,
                3
            );
        } else {
            observer.assert_successor();
        }
        world.level.shutdown().await;
    }
    Ok(())
}

fn send_java_item_release(player: &Arc<Player>, server: &Arc<Server>) -> TestResult {
    use pumpkin_protocol::java::server::play::{SPlayerAction, Status};
    use pumpkin_util::math::position::BlockPos;

    player
        .client
        .java()
        .ok_or("Java client")?
        .handle_player_action(
            player,
            &SPlayerAction {
                status: (Status::ReleaseItemInUse as i32).into(),
                position: BlockPos::new(0, 0, 0),
                face: 0,
                sequence: 0.into(),
            },
            server,
        );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_bow_release_uses_the_current_same_item_components() -> TestResult {
    use crate::plugin::api::events::entity::projectile_launch::ProjectileLaunchEvent;
    use pumpkin_data::data_component_impl::EnchantmentsImpl;
    use pumpkin_util::Hand;

    struct ReplaceUseOnShot(Arc<ReplacePlayerItemUse>, AtomicBool);
    impl EventRwHandler<ProjectileLaunchEvent> for ReplaceUseOnShot {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut ProjectileLaunchEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.shooter_id == Some(self.0.player.entity_id())
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    assert!(send_java_item_release(&self.0.player, server).is_ok());
                    self.0.start_successor();
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let bow = ItemStack::new(1, &Item::BOW);
    let mut infinity = bow.clone();
    infinity.set_data_component(EnchantmentsImpl {
        enchantment: vec![(&pumpkin_data::Enchantment::INFINITY, 1)].into(),
    });
    player.inventory().set_held_item(infinity.clone());
    player
        .living_entity
        .set_active_hand(Hand::Right, infinity, 71_980);
    player
        .inventory()
        .set_slot(1, ItemStack::new(2, &Item::ARROW));
    player.inventory().set_held_item(bow);
    let observer = Arc::new(ReplacePlayerItemUse {
        player: player.clone(),
        trigger: GameEvent::ItemInteractFinish,
        calls: std::sync::atomic::AtomicU32::new(0),
        replace: true,
    });
    server
        .plugin_manager
        .register_blocking::<ProjectileLaunchEvent, _>(
            Arc::new(ReplaceUseOnShot(observer.clone(), AtomicBool::new(false))),
            EventPriority::Normal,
            None,
        );
    send_java_item_release(&player, &server)?;
    assert_eq!(player.inventory().get_slot(1).item_count, 1);
    assert_eq!(player.inventory().held_item().get_damage(), 1);
    observer.assert_successor();
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_hotbar_change_cancels_the_main_hand_draw_only() -> TestResult {
    use pumpkin_protocol::java::server::play::{SPlayerAction, SSetHeldItem, Status};
    use pumpkin_util::{Hand, math::position::BlockPos};

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let client = player.client.java().ok_or("Java player")?;
    let inventory = player.inventory();
    let bow = ItemStack::new(1, &Item::BOW);
    let other_bow = ItemStack::new(1, &Item::BOW);
    assert_ne!(bow.uid, other_bow.uid);
    inventory.set_slot(0, bow.clone());
    inventory.set_slot(1, other_bow);
    inventory.set_slot(2, ItemStack::new(2, &Item::ARROW));
    player
        .living_entity
        .set_active_hand(Hand::Right, bow, 71_980);

    let remaining_draw_ticks = player.living_entity.item_use_time.load(Ordering::Relaxed);
    client.handle_set_held_item(&server, &player, &SSetHeldItem { slot: 0 });
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        remaining_draw_ticks
    );
    client.handle_set_held_item(&server, &player, &SSetHeldItem { slot: 1 });
    assert_eq!(inventory.get_selected_slot(), 1);
    assert!(
        player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        0
    );
    send_java_item_release(&player, &server)?;
    assert_eq!(inventory.get_slot(2).item_count, 2);
    assert_eq!(inventory.held_item().get_damage(), 0);

    let offhand_bow = ItemStack::new(1, &Item::BOW);
    inventory.set_stack_in_hand(Hand::Left, offhand_bow.clone());
    player
        .living_entity
        .set_active_hand(Hand::Left, offhand_bow, 71_980);
    client.handle_set_held_item(&server, &player, &SSetHeldItem { slot: 0 });
    assert_eq!(inventory.get_selected_slot(), 0);
    assert_eq!(
        *player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        Some(Hand::Left)
    );
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        remaining_draw_ticks
    );
    send_java_item_release(&player, &server)?;
    assert_eq!(inventory.get_slot(2).item_count, 1);
    assert_eq!(inventory.off_hand_item().get_damage(), 1);

    let active = inventory.held_item();
    let replacement = inventory.off_hand_item();
    player
        .living_entity
        .set_active_hand(Hand::Right, active.clone(), 71_980);
    client.handle_player_action(
        &player,
        &SPlayerAction {
            status: (Status::SwapItem as i32).into(),
            position: BlockPos::new(0, 0, 0),
            face: 0,
            sequence: 0.into(),
        },
        &server,
    );
    assert_eq!(inventory.held_item().uid, replacement.uid);
    assert_eq!(inventory.off_hand_item().uid, active.uid);
    assert!(
        player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        0
    );
    send_java_item_release(&player, &server)?;
    assert_eq!(inventory.get_slot(2).item_count, 1);
    assert_eq!(inventory.held_item().get_damage(), replacement.get_damage());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn displaced_blocking_stack_does_not_protect_or_damage_its_replacement() -> TestResult {
    use pumpkin_data::damage::DamageType;
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let living = &player.living_entity;
    let shield = ItemStack::new(1, &Item::SHIELD);
    let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
    let inventory = player.inventory();
    inventory.set_held_item(shield.clone());
    living.set_active_hand(Hand::Right, shield.clone(), shield.get_max_use_time() - 20);
    assert!(living.is_blocking());
    let forward = Vector3::rotation_vector(0.0, f64::from(living.entity.head_yaw.load()));
    let origin = Some(player.position() + forward);
    inventory.set_held_item(sword.clone());
    assert_eq!(
        living.apply_item_blocking(
            player.as_ref(),
            &world,
            &DamageType::PLAYER_ATTACK,
            6.0,
            origin,
            None
        ),
        None
    );
    assert!(inventory.held_item().are_equal(&sword));

    inventory.set_held_item(shield);
    assert!(
        living
            .apply_item_blocking(
                player.as_ref(),
                &world,
                &DamageType::PLAYER_ATTACK,
                6.0,
                origin,
                None
            )
            .is_some_and(|blocked| blocked > 0.0)
    );
    assert!(inventory.held_item().get_damage() > 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_hotbar_finish_precedes_selection_and_preserves_a_new_offhand_use() -> TestResult {
    use pumpkin_protocol::java::server::play::SSetHeldItem;
    use pumpkin_util::Hand;

    struct UseOffhand(Arc<Player>, AtomicBool);
    impl EventRwHandler<GenericGameEvent> for UseOffhand {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::ItemInteractFinish.name()
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    assert_eq!(self.0.inventory().get_selected_slot(), 0);
                    self.0.living_entity.set_active_hand(
                        Hand::Left,
                        self.0.inventory().off_hand_item(),
                        500,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let shield = ItemStack::new(1, &Item::SHIELD);
    let bow = ItemStack::new(1, &Item::BOW);
    player.inventory().set_slot(0, shield.clone());
    player
        .inventory()
        .set_slot(1, ItemStack::new(1, &Item::STICK));
    player.inventory().set_slot(
        pumpkin_inventory::player::player_inventory::PlayerInventory::OFF_HAND_SLOT,
        bow.clone(),
    );
    player
        .living_entity
        .set_active_hand(Hand::Right, shield, 500);
    let observer = Arc::new(UseOffhand(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);
    player
        .client
        .java()
        .ok_or("Java client")?
        .handle_set_held_item(&server, &player, &SSetHeldItem { slot: 1 });
    assert!(observer.1.load(Ordering::Relaxed));
    assert_eq!(player.inventory().get_selected_slot(), 1);
    assert_eq!(
        player
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|stack| stack.uid),
        Some(bow.uid)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_trident_release_keeps_the_damage_listeners_replacement() -> TestResult {
    use crate::plugin::api::events::player::player_item_damage::PlayerItemDamageEvent;
    use pumpkin_util::Hand;

    struct ReplaceTrident(AtomicBool);
    impl EventRwHandler<PlayerItemDamageEvent> for ReplaceTrident {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerItemDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.store(true, Ordering::Relaxed);
                event
                    .player
                    .inventory()
                    .set_held_item(ItemStack::new(1, &Item::DIAMOND_SWORD));
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let trident = ItemStack::new(1, &Item::TRIDENT);
    player.inventory().set_held_item(trident.clone());
    player
        .living_entity
        .set_active_hand(Hand::Right, trident, 71_980);
    let listener = Arc::new(ReplaceTrident(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerItemDamageEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    send_java_item_release(&player, &server)?;
    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(player.inventory().held_item().item, &Item::DIAMOND_SWORD);
    assert!(
        !world
            .entities
            .load()
            .iter()
            .any(|entity| entity.get_entity().entity_type == &EntityType::TRIDENT)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_trident_release_keeps_a_cancelled_riptide_listeners_successor() -> TestResult {
    use crate::plugin::api::events::player::player_riptide::PlayerRiptideEvent;
    use pumpkin_data::{data_component_impl::EnchantmentsImpl, enchantment::Enchantment};
    use pumpkin_util::Hand;

    struct CancelRiptide(ReplacePlayerItemUse);

    impl EventRwHandler<PlayerRiptideEvent> for CancelRiptide {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerRiptideEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.calls.fetch_add(1, Ordering::Relaxed);
                self.0.start_successor();
                event.cancelled = true;
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    // Supply wetness directly to exercise release and cancellation.
    player
        .get_entity()
        .touching_water
        .store(true, Ordering::Relaxed);
    let mut trident = ItemStack::new(1, &Item::TRIDENT);
    trident.set_data_component(EnchantmentsImpl {
        enchantment: vec![(&Enchantment::RIPTIDE, 1)].into(),
    });
    player.inventory().set_held_item(trident.clone());
    player
        .living_entity
        .set_active_hand(Hand::Right, trident, 71_980);
    let observer = Arc::new(CancelRiptide(ReplacePlayerItemUse {
        player: player.clone(),
        trigger: GameEvent::ItemInteractFinish,
        calls: std::sync::atomic::AtomicU32::new(0),
        replace: true,
    }));
    server
        .plugin_manager
        .register_blocking::<PlayerRiptideEvent, _>(observer.clone(), EventPriority::Normal, None);
    assert!(player.get_entity().is_in_water_or_rain());
    assert_eq!(
        player
            .inventory()
            .held_item()
            .get_enchantment_level(&Enchantment::RIPTIDE),
        1
    );
    let velocity = player.get_entity().velocity.load();
    assert!(!player.living_entity.is_auto_spin_attack());
    send_java_item_release(&player, &server)?;
    assert_eq!(player.get_entity().velocity.load(), velocity);
    assert!(!player.living_entity.is_auto_spin_attack());
    assert_eq!(observer.0.calls.load(Ordering::Relaxed), 1);
    observer.0.assert_successor();
    assert_eq!(
        player
            .inventory()
            .get_stack_in_hand(Hand::Right)
            .get_damage(),
        0
    );
    world.level.shutdown().await;
    Ok(())
}

struct ReplaceBedrockAttribute {
    pig: Arc<PigEntity>,
    called: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ReplaceBedrockAttribute {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use crate::entity::{attributes::send_attribute_updates_for_living, mob::Mob};
        use pumpkin_data::attributes::Attributes;
        use pumpkin_protocol::{
            bedrock::client::update_attributes::CUpdateAttributes,
            packet::Packet,
            serial::{PacketRead, PacketWrite},
        };
        Box::pin(async move {
            if event.player.client.bedrock().is_none()
                || event.packet_id != CUpdateAttributes::PACKET_ID
            {
                return;
            }
            let Ok(mut original) = CUpdateAttributes::read(&mut event.payload.as_ref()) else {
                return;
            };
            if original.target_runtime_id.0 != self.pig.get_entity().entity_id as u64
                || self.called.swap(true, Ordering::Relaxed)
            {
                return;
            }
            let living = &self.pig.get_mob_entity().living_entity;
            living.set_attribute_base(&Attributes::ATTACK_DAMAGE, 13.0);
            send_attribute_updates_for_living(living, vec![Attributes::ATTACK_DAMAGE]);
            // Include the superseded attack value alongside an unrelated override.
            if let Some(attack) = original.attribute_list.first() {
                original.attribute_list.push(
                    pumpkin_protocol::bedrock::client::update_attributes::AttributeData {
                        min_value: attack.min_value,
                        max_value: 20.0,
                        current_value: 19.0,
                        default_min_value: attack.default_min_value,
                        default_max_value: 20.0,
                        default_value: 20.0,
                        name: "minecraft:health".into(),
                        modifiers: Vec::new(),
                    },
                );
            }
            let mut extra = Vec::new();
            assert!(original.write(&mut extra).is_ok());
            event.extra_packets.push((event.packet_id, extra.into()));
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_shield_attribute_guard_keeps_an_unrelated_observer_override() -> TestResult {
    use crate::entity::{attributes::send_guarded_attribute_updates, mob::Mob};
    use pumpkin_data::attributes::Attributes;
    use pumpkin_protocol::{
        bedrock::client::update_attributes::CUpdateAttributes, packet::Packet, serial::PacketRead,
    };
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (_viewer, mut packets) = bedrock_player(&server, &world, "ShieldViewer").await?;
    let pig = PigEntity::new(Entity::new(world.clone(), CENTER, &EntityType::PIG));
    world.spawn_entity(pig.clone());
    while packets.try_recv().is_ok() {}
    let observer = Arc::new(ReplaceBedrockAttribute {
        pig: pig.clone(),
        called: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

    let living = &pig.get_mob_entity().living_entity;
    living.set_attribute_base(&Attributes::ATTACK_DAMAGE, 3.0);
    send_guarded_attribute_updates(living, &[Attributes::ATTACK_DAMAGE]);

    let mut attack = Vec::new();
    let mut health = None;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) == CUpdateAttributes::PACKET_ID {
            let update = CUpdateAttributes::read(&mut payload.as_ref())?;
            if update.target_runtime_id.0 == pig.get_entity().entity_id as u64 {
                for attribute in update.attribute_list {
                    match attribute.name.as_str() {
                        "minecraft:attack_damage" => attack.push(attribute.current_value),
                        "minecraft:health" => health = Some(attribute.current_value),
                        _ => {}
                    }
                }
            }
        }
    }
    assert!(observer.called.load(Ordering::Relaxed));
    assert_eq!(attack, [13.0]);
    assert_eq!(health, Some(19.0));
    world.level.shutdown().await;
    Ok(())
}

async fn inventory_equipment_seen_by(
    watcher: &Player,
    peer: tokio::io::DuplexStream,
    actor_id: i32,
) -> Result<Vec<(i8, u16)>, Box<dyn std::error::Error>> {
    use pumpkin_protocol::java::client::play::CKeepAlive;
    assert!(
        watcher
            .client
            .java()
            .ok_or("Java watcher")?
            .try_send_packet(&CKeepAlive::new(73))
    );
    let (updates, _) = read_equipment_updates(peer, actor_id).await?;
    Ok(updates
        .iter()
        .map(|(slot, stack)| (*slot, stack.item.id))
        .collect())
}

struct EquipmentEvents(std::sync::atomic::AtomicUsize);
impl EventRwHandler<GenericGameEvent> for EquipmentEvents {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut GenericGameEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.event_key == GameEvent::Equip.name()
                || event.event_key == GameEvent::Unequip.name()
            {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_player_inventory_publishes_committed_armor_and_creative_hand() -> TestResult {
    use pumpkin_data::{attributes::Attributes, data_component_impl::EquipmentSlot};
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::server::play::{SSetCreativeSlot, SlotActionType},
    };
    use pumpkin_util::GameMode;
    use std::sync::atomic::AtomicUsize;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _player_peer) = java_player(&server, &world, "ArmorWearer")?;
    let (watcher, peer) = java_equipment_watcher(&server, &world)?;
    let entity: Arc<dyn EntityBase> = player.clone();
    player.get_entity().set_pos(CENTER);
    world.entity_tracker.add_entity(&entity, &world);
    world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or("Player tracker")?
        .add_pairing(&watcher);

    let chestplate = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
    player
        .get_entity()
        .first_tick
        .store(false, Ordering::Relaxed);
    let equipment_events = Arc::new(EquipmentEvents(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            equipment_events.clone(),
            EventPriority::Normal,
            None,
        );
    let armor = || player.living_entity.get_attribute_value(&Attributes::ARMOR);
    assert_eq!(armor(), 0.0);
    *player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour()
        .cursor_stack
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = chestplate;
    for (mode, expected_armor) in [
        (SlotActionType::Pickup, 8.0),
        (SlotActionType::QuickMove, 0.0),
    ] {
        player.on_slot_click(player_inventory_click(6, mode), &server);
        assert_eq!(armor(), expected_armor);
    }
    assert_eq!(equipment_events.0.load(Ordering::Relaxed), 2);

    assert_eq!(player.inventory().get_selected_slot(), 0);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::DIRT));
    assert_eq!(player.inventory().held_item().item, &Item::DIRT);
    player.on_slot_click(player_inventory_click(36, SlotActionType::Pickup), &server);
    assert!(player.inventory().held_item().is_empty());
    assert_eq!(equipment_events.0.load(Ordering::Relaxed), 2);
    player.gamemode.store(GameMode::Creative);
    player
        .client
        .java()
        .ok_or("Java player")?
        .handle_set_creative_slot(
            &player,
            SSetCreativeSlot::new(
                36,
                ItemStackSerializer::from(ItemStack::new(1, &Item::DIAMOND_SWORD)),
            ),
        )?;
    assert_eq!(
        player
            .living_entity
            .get_attribute_value(&Attributes::ATTACK_DAMAGE),
        7.0
    );
    let equipment = inventory_equipment_seen_by(&watcher, peer, player.entity_id()).await?;
    assert_eq!(
        equipment,
        [
            (
                EquipmentSlot::CHEST.discriminant(),
                Item::DIAMOND_CHESTPLATE.id
            ),
            (EquipmentSlot::CHEST.discriminant(), Item::AIR.id),
            (EquipmentSlot::MAIN_HAND.discriminant(), Item::AIR.id),
            (
                EquipmentSlot::MAIN_HAND.discriminant(),
                Item::DIAMOND_SWORD.id
            ),
        ]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "The same packet sequence verifies the failed response and committed equipment."
)]
async fn bedrock_player_inventory_publishes_committed_armor() -> TestResult {
    use pumpkin_data::{attributes::Attributes, data_component_impl::EquipmentSlot};
    use pumpkin_protocol::bedrock::{
        client::item_stack_response::CItemStackResponse,
        network_item::{ContainerName, FullContainerName},
        server::{
            inventory_transaction::{
                InventoryAction, NormalTransactionData, SInventoryTransaction, TransactionData,
                WINDOW_ID_ARMOUR,
            },
            item_stack_request::{
                ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                SItemStackRequest,
            },
        },
    };
    use pumpkin_protocol::{Packet, codec::var_uint::VarUInt, serial::PacketRead};

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut player_packets) = bedrock_player(&server, &world, "ArmorWearer").await?;
    let (watcher, peer) = java_equipment_watcher(&server, &world)?;
    let entity: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&entity, &world);
    world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or("Player tracker")?
        .add_pairing(&watcher);

    let chestplate = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    let armor = || player.living_entity.get_attribute_value(&Attributes::ARMOR);
    assert_eq!(armor(), 0.0);
    client.handle_inventory_action(
        &player,
        SInventoryTransaction {
            legacy_request_id: 0.into(),
            legacy_set_item_slots: Vec::new(),
            has_value: true,
            actions: vec![InventoryAction {
                source_type: 0,
                window_id: Some(WINDOW_ID_ARMOUR),
                source_flags: None,
                inventory_slot: 1,
                old_item: ItemStack::EMPTY.into(),
                new_item: (&chestplate).into(),
            }],
            transaction_type: pumpkin_protocol::codec::var_uint::VarUInt(0),
            transaction_data: TransactionData::Normal(NormalTransactionData),
        },
    );
    assert_eq!(armor(), 8.0);
    let chest_index = player
        .inventory()
        .equipment_slot_index(&EquipmentSlot::CHEST)
        .ok_or("Chest slot")?;
    let chest = player.inventory().get_slot(chest_index);
    assert_eq!(chest.item, &Item::DIAMOND_CHESTPLATE);
    let destroy = || ItemStackRequestAction::Destroy {
        count: 1,
        source: ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name: ContainerName::Armor,
                dynamic_id: None,
            },
            slot_id: 1,
            stack_id: chest.uid.get(),
        },
    };
    while player_packets.try_recv().is_ok() {}
    client.handle_item_stack_request(
        &player,
        SItemStackRequest {
            requests: vec![ItemStackRequest {
                request_id: (-1).into(),
                // The first action removes the armor and the repeated action fails.
                actions: vec![destroy(), destroy()],
                filter_strings: Vec::new(),
                filter_cause: 0,
            }],
        },
    );
    assert_eq!(armor(), 0.0);
    let mut acknowledged_failure = false;
    while let Ok(packet) = player_packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CItemStackResponse::PACKET_ID
        {
            let mut payload = payload.as_ref();
            assert_eq!(VarUInt::read(&mut payload)?.0, 1);
            assert_eq!(u8::read(&mut payload)?, 1);
            acknowledged_failure = true;
        }
    }
    assert!(acknowledged_failure);
    let equipment = inventory_equipment_seen_by(&watcher, peer, player.entity_id()).await?;
    assert_eq!(
        equipment,
        [
            (
                EquipmentSlot::CHEST.discriminant(),
                Item::DIAMOND_CHESTPLATE.id
            ),
            (EquipmentSlot::CHEST.discriminant(), Item::AIR.id),
        ]
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_food_use_cannot_expire_inside_its_finish_observer() -> TestResult {
    use pumpkin_util::Hand;

    struct TickAtFinish(Arc<Player>, AtomicBool);
    impl EventRwHandler<GenericGameEvent> for TickAtFinish {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::ItemInteractFinish.name()
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    self.0.living_entity.tick(self.0.as_ref(), server);
                    self.0.living_entity.set_active_hand(
                        Hand::Left,
                        ItemStack::new(1, &Item::BOW),
                        77,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player.hunger_manager.level.store(10);
    let apple = ItemStack::new(1, &Item::APPLE);
    player.inventory().set_held_item(apple.clone());
    player
        .living_entity
        .set_active_hand(Hand::Right, apple.clone(), 1);
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        1
    );
    let listener = Arc::new(TickAtFinish(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(listener.clone(), EventPriority::Normal, None);

    player.living_entity.clear_active_hand();

    assert!(listener.1.load(Ordering::Relaxed));
    assert_eq!(player.get_food_level(), 10);
    assert!(player.inventory().held_item().are_equal(&apple));
    assert_eq!(
        player.living_entity.item_use_time.load(Ordering::Relaxed),
        77
    );
    assert_eq!(
        *player
            .living_entity
            .active_hand
            .lock()
            .unwrap_or_else(PoisonError::into_inner),
        Some(Hand::Left)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_crossbow_use_does_not_charge_in_its_finish_observer() -> TestResult {
    use crate::item::items::crossbow::CrossbowItem;
    use pumpkin_data::data_component_impl::ChargedProjectilesImpl;
    use pumpkin_util::Hand;

    struct TickAtFinish(Arc<Player>, AtomicBool);
    impl EventRwHandler<GenericGameEvent> for TickAtFinish {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut GenericGameEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.event_key == GameEvent::ItemInteractFinish.name()
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    self.0.living_entity.tick(self.0.as_ref(), server);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let crossbow = ItemStack::new(1, &Item::CROSSBOW);
    player.inventory().set_held_item(crossbow.clone());
    player
        .inventory()
        .set_slot(1, ItemStack::new(2, &Item::ARROW));
    let remaining_ticks = CrossbowItem::USE_DURATION - 25;
    let listener = Arc::new(TickAtFinish(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(listener.clone(), EventPriority::Normal, None);

    player
        .living_entity
        .set_active_hand(Hand::Right, crossbow.clone(), remaining_ticks);
    player.living_entity.clear_active_hand();
    assert!(listener.1.load(Ordering::Relaxed));
    assert_eq!(player.inventory().get_slot(1).item_count, 2);
    assert!(player.inventory().held_item().are_equal(&crossbow));

    player
        .living_entity
        .set_active_hand(Hand::Right, crossbow, remaining_ticks);
    player.living_entity.tick(player.as_ref(), &server);
    assert_eq!(player.inventory().get_slot(1).item_count, 1);
    assert!(
        player
            .inventory()
            .held_item()
            .get_data_component::<ChargedProjectilesImpl>()
            .is_some_and(|charge| !charge.projectiles.is_empty())
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn item_use_expiry_consumes_the_original_stack_when_a_callback_selects_another_slot()
-> TestResult {
    use pumpkin_data::data_component_impl::UseCooldownImpl;
    use pumpkin_protocol::java::{client::play::CSetHealth, server::play::SSetHeldItem};
    use pumpkin_util::Hand;

    struct SelectDuringFinish(AtomicBool);
    impl EventRwHandler<PacketSentEvent> for SelectDuringFinish {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetHealth::to_id(CURRENT_MC_VERSION)
                    && !self.0.swap(true, Ordering::Relaxed)
                    && let Some(client) = event.player.client.java()
                {
                    client.handle_set_held_item(server, &event.player, &SSetHeldItem { slot: 1 });
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player.hunger_manager.level.store(10);
    let mut apple = ItemStack::new(1, &Item::APPLE);
    apple.set_data_component(UseCooldownImpl::new(
        2.0,
        Some("minecraft:test_food".to_owned()),
    ));
    let sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
    player.inventory().set_slot(0, apple.clone());
    player.inventory().set_slot(1, sword.clone());
    player
        .living_entity
        .set_active_hand(Hand::Right, apple.clone(), 1);
    let listener = Arc::new(SelectDuringFinish(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);

    assert!(!player.is_on_cooldown("minecraft:test_food"));
    player.living_entity.tick(player.as_ref(), &server);
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;

    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(player.inventory().get_selected_slot(), 1);
    assert_eq!(player.get_food_level(), 14);
    assert!(player.inventory().get_slot(0).is_empty());
    assert!(player.inventory().get_slot(1).are_equal(&sword));
    assert!(player.is_on_cooldown("minecraft:test_food"));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn item_use_expiry_publishes_the_remainder_before_the_health_update() -> TestResult {
    use pumpkin_protocol::java::client::play::CSetHealth;
    use pumpkin_util::Hand;

    struct ObserveRemainder {
        first_health_packet: std::sync::OnceLock<bool>,
    }
    impl EventRwHandler<PacketSentEvent> for ObserveRemainder {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetHealth::to_id(CURRENT_MC_VERSION) {
                    self.first_health_packet.get_or_init(|| {
                        let inventory = event.player.inventory();
                        let held = inventory.held_item();
                        held.item == &Item::HONEY_BOTTLE
                            && held.item_count == 1
                            && inventory.count_item(&Item::GLASS_BOTTLE) == 1
                    });
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player.hunger_manager.level.store(10);
    let inventory = player.inventory();
    let honey = ItemStack::new(2, &Item::HONEY_BOTTLE);
    let replacement = ItemStack::new(2, &Item::HONEY_BOTTLE);
    assert_ne!(honey.uid, replacement.uid);
    let listener = Arc::new(ObserveRemainder {
        first_health_packet: std::sync::OnceLock::new(),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);

    inventory.set_held_item(honey.clone());
    player
        .living_entity
        .set_active_hand(Hand::Right, honey.clone(), 1);
    inventory.set_held_item(replacement.clone());
    player.living_entity.tick(player.as_ref(), &server);
    assert!(inventory.held_item().are_equal(&replacement));
    assert_eq!(inventory.held_item().uid, replacement.uid);
    assert_eq!(player.get_food_level(), 10);
    assert!(!inventory.contains_item(&Item::GLASS_BOTTLE));
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert_eq!(listener.first_health_packet.get(), None);

    inventory.set_held_item(honey.clone());
    player.living_entity.set_active_hand(Hand::Right, honey, 1);
    player.living_entity.tick(player.as_ref(), &server);
    assert_eq!(player.get_food_level(), 16);
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert_eq!(listener.first_health_packet.get(), Some(&true));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_bow_finish_uses_the_current_stack_vibration_setting() -> TestResult {
    use pumpkin_data::data_component_impl::UseEffectsImpl;
    use pumpkin_util::Hand;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let observer = Arc::new(ReplacePlayerItemUse {
        player: player.clone(),
        trigger: GameEvent::ItemInteractFinish,
        calls: std::sync::atomic::AtomicU32::new(0),
        replace: false,
    });
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(observer.clone(), EventPriority::Normal, None);

    let bow = ItemStack::new(1, &Item::BOW);
    let mut quiet = bow.clone();
    quiet.set_data_component(UseEffectsImpl {
        interact_vibrations: false,
        ..UseEffectsImpl::DEFAULT
    });
    for (old, current, expected) in [(&bow, &quiet, 0), (&quiet, &bow, 1)] {
        player.inventory().set_held_item(old.clone());
        player
            .living_entity
            .set_active_hand(Hand::Right, old.clone(), 71_980);
        player.inventory().set_held_item(current.clone());
        send_java_item_release(&player, &server)?;
        assert_eq!(observer.calls.load(Ordering::Relaxed), expected);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_rejected_equipment_swap_does_not_start_blocking() -> TestResult {
    use pumpkin_data::data_component_impl::{
        BlocksAttacksImpl, EnchantmentsImpl, EquipmentSlot, EquippableImpl,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let mut helmet = ItemStack::new(1, &Item::IRON_HELMET);
    helmet.set_data_component(EnchantmentsImpl {
        enchantment: vec![(&pumpkin_data::Enchantment::BINDING_CURSE, 1)].into(),
    });
    assert!(helmet.has_prevent_armor_change());
    let slot = player
        .inventory()
        .equipment_slot_index(&EquipmentSlot::HEAD)
        .ok_or("Head slot")?;
    player.inventory().set_slot(slot, helmet.clone());
    let mut held = ItemStack::new(1, &Item::FLINT_AND_STEEL);
    held.set_data_component(BlocksAttacksImpl::DEFAULT);
    held.set_data_component(
        helmet
            .get_data_component::<EquippableImpl>()
            .ok_or("Helmet use component")?
            .clone(),
    );
    player.inventory().set_held_item(held.clone());

    player
        .client
        .java()
        .ok_or("Java player")?
        .handle_use_item(&player, &main_hand_use(1), &server);
    assert!(player.inventory().get_slot(slot).are_equal(&helmet));
    assert!(player.inventory().held_item().are_equal(&held));
    assert!(
        player
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hand_swapping_locks_inventory_before_equipment() -> TestResult {
    use pumpkin_util::Hand;
    use std::sync::{TryLockError, mpsc};
    use std::time::{Duration, Instant};

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let inventory = player.inventory();
    inventory.set_held_item(ItemStack::new(1, &Item::STICK));
    inventory.set_stack_in_hand(Hand::Left, ItemStack::new(1, &Item::SHIELD));

    let equipment = player
        .living_entity
        .entity_equipment
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let (finished, completion) = mpsc::channel();
    let worker = player.clone();
    std::thread::spawn(move || {
        worker.swap_item();
        let _ = finished.send(());
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    let acquired_main_first = loop {
        if matches!(
            inventory.main_inventory.try_read(),
            Err(TryLockError::WouldBlock)
        ) {
            break true;
        }
        if Instant::now() >= deadline {
            break false;
        }
        std::thread::yield_now();
    };
    drop(equipment);
    completion.recv_timeout(Duration::from_secs(5))?;
    assert!(
        acquired_main_first,
        "swap must take the main inventory before equipment"
    );
    assert_eq!(inventory.held_item().item, &Item::SHIELD);
    assert_eq!(inventory.get_stack_in_hand(Hand::Left).item, &Item::STICK);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_creative_equipment_observer_can_close_the_same_screen() -> TestResult {
    use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
    use pumpkin_protocol::java::client::play::CSetEquipment;
    use pumpkin_protocol::java::server::play::SSetCreativeSlot;

    struct CloseOnEquipment(Arc<Player>, AtomicBool);
    impl EventRwHandler<PacketSentEvent> for CloseOnEquipment {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetEquipment::to_id(CURRENT_MC_VERSION)
                    && event
                        .payload
                        .as_ref()
                        .get_var_int()
                        .is_ok_and(|id| id.0 == self.0.entity_id())
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    self.0.close_handled_screen();
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_player(&server, &world, "ScreenOwner")?;
    let (watcher, _wire) = java_equipment_watcher(&server, &world)?;
    let entity: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&entity, &world);
    world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or("Player tracker")?
        .add_pairing(&watcher);
    let close = Arc::new(CloseOnEquipment(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(close.clone(), EventPriority::Normal, None);
    player.gamemode.store(pumpkin_util::GameMode::Creative);
    player
        .client
        .java()
        .ok_or("Java player")?
        .handle_set_creative_slot(
            &player,
            SSetCreativeSlot::new(
                6,
                ItemStackSerializer::from(ItemStack::new(1, &Item::DIAMOND_CHESTPLATE)),
            ),
        )?;
    java_writer_fence(watcher.client.java().ok_or("Java watcher")?).await?;
    assert!(close.1.load(Ordering::Relaxed));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_successful_armor_swap_starts_the_original_stack_cooldown() -> TestResult {
    use pumpkin_data::data_component_impl::UseCooldownImpl;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let mut helmet = ItemStack::new(1, &Item::IRON_HELMET);
    helmet.set_data_component(UseCooldownImpl {
        seconds: 5.0,
        cooldown_group: Some("minecraft:test_helmets".to_owned()),
    });
    let mut second = ItemStack::new(1, &Item::GOLDEN_HELMET);
    second.set_data_component(
        helmet
            .get_use_cooldown()
            .ok_or("Expected cooldown")?
            .clone(),
    );
    let head = player
        .inventory()
        .equipment_slot_index(&pumpkin_data::data_component_impl::EquipmentSlot::HEAD)
        .ok_or("Head slot")?;
    let client = player.client.java().ok_or("Java player")?;
    for (stack, sequence) in [(helmet, 1), (second, 2)] {
        player.inventory().set_held_item(stack);
        client.handle_use_item(&player, &main_hand_use(sequence), &server);
        assert!(player.is_on_cooldown("minecraft:test_helmets"));
        assert_eq!(player.inventory().get_slot(head).item, &Item::IRON_HELMET);
    }
    assert_eq!(player.inventory().held_item().item, &Item::GOLDEN_HELMET);
    world.level.shutdown().await;
    Ok(())
}

use crate::plugin::api::events::player::{
    player_advancement_done::PlayerAdvancementDoneEvent, player_item_break::PlayerItemBreakEvent,
    player_item_damage::PlayerItemDamageEvent,
};
use std::sync::atomic::AtomicU32;

struct ObserveDurability {
    replace: AtomicBool,
    breaks: AtomicU32,
    awards: AtomicU32,
}

impl EventRwHandler<PlayerItemDamageEvent> for ObserveDurability {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerItemDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.replace.load(Ordering::Relaxed) {
                event
                    .player
                    .inventory()
                    .set_held_item(ItemStack::new(1, &Item::STICK));
            }
        })
    }
}
impl EventRwHandler<PlayerItemBreakEvent> for ObserveDurability {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut PlayerItemBreakEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            self.breaks.fetch_add(1, Ordering::Relaxed);
        })
    }
}
impl EventRwHandler<PlayerAdvancementDoneEvent> for ObserveDurability {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerAdvancementDoneEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.advancement_id.ends_with("nether/ride_strider") {
                self.awards.fetch_add(1, Ordering::Relaxed);
            }
        })
    }
}

fn listen_for_durability_criterion(
    player: &Arc<Player>,
    advancement: &'static pumpkin_data::Advancement,
) {
    let mut progress = player
        .advancements
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    progress.set_player(player);
    assert!(
        !progress
            .progress
            .get_mut_or_start_progress(advancement)
            .is_done()
    );
    progress.register_listeners(advancement);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn durability_break_does_not_animate_a_newly_selected_item() -> TestResult {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    use pumpkin_protocol::java::client::play::CEntityStatus;

    #[derive(Default)]
    struct SwitchOnDamage {
        breaks: AtomicU32,
        animations: AtomicU32,
    }
    impl EventRwHandler<PlayerItemDamageEvent> for SwitchOnDamage {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerItemDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.player.inventory().set_selected_slot(1);
            })
        }
    }
    impl EventRwHandler<PlayerItemBreakEvent> for SwitchOnDamage {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerItemBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.breaks.fetch_add(1, Ordering::Relaxed);
            })
        }
    }
    impl EventRwHandler<PacketSentEvent> for SwitchOnDamage {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CEntityStatus::to_id(CURRENT_MC_VERSION)
                    && event.payload.get(4)
                        == Some(
                            &(crate::entity::equipment_break_status(&EquipmentSlot::MAIN_HAND)
                                as u8),
                        )
                {
                    self.animations.fetch_add(1, Ordering::Relaxed);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let actor: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&actor, &world);
    let observer = Arc::new(SwitchOnDamage::default());
    server
        .plugin_manager
        .register_blocking::<PlayerItemDamageEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PlayerItemBreakEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    world.send_entity_status(
        player.get_entity(),
        crate::entity::equipment_break_status(&EquipmentSlot::MAIN_HAND),
        pumpkin_protocol::bedrock::server::actor_event::ActorEventID::None,
    );
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert_eq!(observer.animations.swap(0, Ordering::Relaxed), 1);
    let mut rod = ItemStack::new(1, &Item::WARPED_FUNGUS_ON_A_STICK);
    rod.set_damage(rod.get_max_damage().ok_or("Rod durability")? - 1);
    player.inventory().set_selected_slot(0);
    player.inventory().set_slot(0, rod.clone());
    player
        .inventory()
        .set_slot(1, ItemStack::new(1, &Item::STICK));
    assert!(player.damage_item_in_slot_matching(&EquipmentSlot::MAIN_HAND, 0, &rod, 1));
    assert!(player.inventory().get_slot(0).is_empty());
    assert_eq!(player.inventory().held_item().item, &Item::STICK);
    assert_eq!(observer.breaks.load(Ordering::Relaxed), 1);
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert_eq!(observer.animations.load(Ordering::Relaxed), 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_durability_does_not_emit_break_or_award_ride_criterion() -> TestResult {
    use pumpkin_data::{Advancement, data_component_impl::EquipmentSlot};

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    let strider: Arc<dyn EntityBase> =
        Arc::new(Entity::new(world.clone(), CENTER, &EntityType::STRIDER));
    strider
        .get_entity()
        .add_passenger(strider.clone(), player.clone());
    let advancement = Advancement::NETHER_RIDE_STRIDER;
    listen_for_durability_criterion(&player, advancement);
    let observer = Arc::new(ObserveDurability {
        replace: AtomicBool::new(true),
        breaks: AtomicU32::new(0),
        awards: AtomicU32::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<PlayerItemDamageEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PlayerItemBreakEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PlayerAdvancementDoneEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );

    let mut rod = ItemStack::new(1, &Item::WARPED_FUNGUS_ON_A_STICK);
    rod.set_damage(rod.get_max_damage().ok_or("Rod durability")? - 1);
    player.inventory().set_held_item(rod.clone());
    assert!(!player.damage_item_in_slot_matching(&EquipmentSlot::MAIN_HAND, 0, &rod, 1));
    assert_eq!(player.inventory().held_item().item, &Item::STICK);
    assert_eq!(
        observer.breaks.load(Ordering::Relaxed),
        0,
        "rejected damage emitted a break"
    );
    assert_eq!(
        observer.awards.load(Ordering::Relaxed),
        0,
        "rejected damage awarded the criterion"
    );

    observer.replace.store(false, Ordering::Relaxed);
    player.inventory().set_held_item(rod.clone());
    assert!(player.damage_item_in_slot_matching(&EquipmentSlot::MAIN_HAND, 0, &rod, 1));
    assert_eq!(observer.breaks.load(Ordering::Relaxed), 1);
    assert_eq!(observer.awards.load(Ordering::Relaxed), 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_container_resync_observer_can_close_the_screen() -> TestResult {
    use crate::plugin::player::inventory_interact::InventoryClickEvent;
    use pumpkin_protocol::{
        codec::item_stack_seralizer::OptionalItemStackHash,
        java::{
            client::play::CSetContainerContent,
            server::play::{SClickSlot, SlotActionType},
        },
    };

    struct CloseOnResync(Arc<Player>, AtomicBool);
    struct CancelClick(AtomicBool);

    impl EventRwHandler<InventoryClickEvent> for CancelClick {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut InventoryClickEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                event.cancelled = self.0.load(Ordering::Relaxed);
            })
        }
    }
    impl EventRwHandler<PacketSentEvent> for CloseOnResync {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetContainerContent::to_id(CURRENT_MC_VERSION)
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    // The writer can overlap the enqueue guard. The fence below
                    // must observe completion of the reentrant close.
                    self.0.close_handled_screen();
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _wire) = java_equipment_watcher(&server, &world)?;
    let sync = player.screen_handler_sync_handler.clone();
    sync.store_player(player.clone());
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update_sync_handler(sync);
    let observer = Arc::new(CloseOnResync(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let cancel = Arc::new(CancelClick(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<InventoryClickEvent, _>(cancel.clone(), EventPriority::Normal, None);
    let click = || SClickSlot {
        sync_id: 0.into(),
        revision: 999.into(),
        slot: 9,
        button: SClickSlot::BUTTON_LEFT,
        mode: SlotActionType::Pickup,
        length_of_array: 0.into(),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    };
    for (gamemode, cancelled) in [
        (pumpkin_util::GameMode::Survival, false),
        (pumpkin_util::GameMode::Survival, true),
        (pumpkin_util::GameMode::Spectator, false),
    ] {
        observer.1.store(false, Ordering::Relaxed);
        cancel.0.store(cancelled, Ordering::Relaxed);
        player.gamemode.store(gamemode);
        player.on_slot_click(click(), &server);
        java_writer_fence(player.client.java().ok_or("Java player")?).await?;
        assert!(
            observer.1.load(Ordering::Relaxed),
            "{gamemode:?}, cancelled={cancelled}"
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_container_resync_keeps_the_newest_wire_revision() -> TestResult {
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::{
            client::play::{CKeepAlive, CSetContainerContent},
            packet_decoder::TCPNetworkDecoder,
        },
    };

    struct ChangeOnContent(Arc<Player>, AtomicBool);
    impl EventRwHandler<PacketSentEvent> for ChangeOnContent {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetContainerContent::to_id(CURRENT_MC_VERSION)
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    self.0
                        .inventory()
                        .set_held_item(ItemStack::new(1, &Item::DIAMOND));
                    self.0.resync_active_inventory_screen();
                }
            })
        }
    }
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, peer) = java_equipment_watcher(&server, &world)?;
    attach_personal_screen(&player);
    let listener = Arc::new(ChangeOnContent(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
    player.resync_active_inventory_screen();
    java_writer_fence(player.client.java().ok_or("Java player")?).await?;
    assert!(listener.1.load(Ordering::Relaxed));
    assert_eq!(player.inventory().held_item().item, &Item::DIAMOND);
    assert!(
        player
            .client
            .java()
            .ok_or("Java player")?
            .try_send_packet(&CKeepAlive::new(73))
    );
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let contents = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        const FIRST_HOTBAR_SLOT: i32 = 36;
        let mut contents = Vec::new();
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) && payload.get_i64_be()? == 73 {
                return Ok::<_, Box<dyn std::error::Error>>(contents);
            }
            if packet.id == CSetContainerContent::to_id(CURRENT_MC_VERSION) {
                assert_eq!(payload.get_container_id(&CURRENT_MC_VERSION)?.0, 0);
                let revision = payload.get_var_int()?.0;
                assert!(payload.get_var_int()?.0 > FIRST_HOTBAR_SLOT);
                for _ in 0..FIRST_HOTBAR_SLOT {
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                }
                let stack =
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                contents.push((revision, stack.0.item.id));
            }
        }
    })
    .await??;
    let revision = player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour()
        .revision
        .load(Ordering::Relaxed) as i32;
    assert_eq!(contents.len(), 2);
    assert_eq!(contents[0].1, Item::AIR.id);
    assert!(contents[0].0 < revision);
    assert_eq!(contents[1], (revision, Item::DIAMOND.id));
    world.level.shutdown().await;
    Ok(())
}

fn player_inventory_click(
    slot: i16,
    mode: pumpkin_protocol::java::server::play::SlotActionType,
) -> pumpkin_protocol::java::server::play::SClickSlot {
    pumpkin_protocol::java::server::play::SClickSlot {
        sync_id: 0.into(),
        revision: 0.into(),
        slot,
        button: 0,
        mode,
        length_of_array: 0.into(),
        array_of_changed_slots: Vec::new(),
        carried_item: pumpkin_protocol::codec::item_stack_seralizer::OptionalItemStackHash(None),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_nested_menu_open_owns_the_handler_and_the_initial_packets() -> TestResult {
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3, inventory::SimpleInventory,
        screen_handler::SharedScreenHandler,
    };
    use pumpkin_protocol::java::{
        client::play::{CKeepAlive, COpenScreen, CSetContainerContent},
        packet_decoder::TCPNetworkDecoder,
    };
    use pumpkin_util::text::TextComponent;

    struct OpenAnother {
        player: Arc<Player>,
        menu: SharedScreenHandler,
        packet_id: i32,
        ran: AtomicBool,
        initial_menu_queued: tokio::sync::Notify,
    }

    impl EventRwHandler<PacketSentEvent> for OpenAnother {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == self.packet_id && !self.ran.swap(true, Ordering::Relaxed) {
                    // Replace the menu after both initial packets are queued but before
                    // the writer decides whether to deliver the triggering packet.
                    self.initial_menu_queued.notified().await;
                    self.player.open_handled_screen_direct(
                        self.menu.clone(),
                        &TextComponent::text("Second"),
                    );
                }
            })
        }
    }

    let open_id = COpenScreen::to_id(CURRENT_MC_VERSION);
    let content_id = CSetContainerContent::to_id(CURRENT_MC_VERSION);
    for (trigger, expected_opens) in [(open_id, &[2][..]), (content_id, &[1, 2][..])] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, peer) = java_equipment_watcher(&server, &world)?;
        player
            .screen_handler_sync_handler
            .store_player(player.clone());
        let create_menu = |id| -> SharedScreenHandler {
            Arc::new(Mutex::new(create_generic_9x3(
                id,
                player.inventory(),
                Arc::new(SimpleInventory::new(27)),
                player.as_ref(),
            )))
        };
        let second = create_menu(2);
        let observer = Arc::new(OpenAnother {
            player: player.clone(),
            menu: second.clone(),
            packet_id: trigger,
            ran: AtomicBool::new(false),
            initial_menu_queued: tokio::sync::Notify::new(),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        player.open_handled_screen_direct(create_menu(1), &TextComponent::text("First"));
        observer.initial_menu_queued.notify_one();
        java_writer_fence(player.client.java().ok_or("Java player")?).await?;
        assert!(observer.ran.load(Ordering::Relaxed));
        assert!(player.is_active_screen(&second));
        assert!(
            player
                .client
                .java()
                .ok_or("Java player")?
                .try_send_packet(&CKeepAlive::new(73))
        );

        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let (opens, contents) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut opens = Vec::new();
            let mut contents = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                let mut payload = packet.payload.as_ref();
                if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) && payload.get_i64_be()? == 73
                {
                    return Ok::<_, Box<dyn std::error::Error>>((opens, contents));
                }
                if packet.id == open_id {
                    opens.push(payload.get_var_int()?.0);
                } else if packet.id == content_id {
                    let screen = payload.get_container_id(&CURRENT_MC_VERSION)?.0;
                    assert_eq!(opens.last().copied(), Some(screen));
                    contents.push(screen);
                }
            }
        })
        .await??;
        assert_eq!(opens.as_slice(), expected_opens);
        assert_eq!(contents, [2], "trigger packet {trigger}, opens {opens:?}");
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_initial_personal_menu_delivers_the_crafting_input_and_cursor() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{inventory_content::CInventoryContent, inventory_slot::CInventorySlot},
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "CraftingPlayer").await?;
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    let ingredient = ItemStack::new(1, &Item::OAK_PLANKS);
    let cursor = ItemStack::new(1, &Item::DIAMOND);
    let cursor_stack = {
        let handler = player
            .player_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        handler.get_slot(1).set_stack(ingredient.clone());
        handler.get_behaviour().cursor_stack.clone()
    };
    *cursor_stack.lock().unwrap_or_else(PoisonError::into_inner) = cursor.clone();

    player.on_screen_handler_opened(&player.player_screen_handler);

    let mut crafting_input = false;
    let mut carried_item = false;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut data = data.as_ref();
        if i32::from(id) == CInventorySlot::PACKET_ID
            && VarUInt::read(&mut data)?.0 == 124
            && VarUInt::read(&mut data)?.0 == 28
        {
            let name =
                Option::<FullContainerName>::read(&mut data)?.ok_or("crafting input container")?;
            assert_eq!(name.container_name, ContainerName::CraftingInput);
            Option::<NetworkItemStackDescriptor>::read(&mut data)?;
            let stack = NetworkItemStackDescriptor::read(&mut data)?;
            assert_eq!(stack.net_id, Some(ingredient.uid));
            crafting_input = true;
        } else if i32::from(id) == CInventoryContent::PACKET_ID && VarUInt::read(&mut data)?.0 == 59
        {
            assert_eq!(VarUInt::read(&mut data)?.0, 1);
            let stack = NetworkItemStackDescriptor::read(&mut data)?;
            assert_eq!(stack.net_id, Some(cursor.uid));
            carried_item = true;
        }
    }
    assert!(crafting_input);
    assert!(carried_item);
    world.level.shutdown().await;
    Ok(())
}

#[derive(Default)]
struct SeeCraft(AtomicBool);
impl EventRwHandler<crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent> for SeeCraft {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.statistic_id.starts_with("Crafted:") {
                assert!(event.player.player_screen_handler.try_lock().is_ok());
                self.0.store(true, Ordering::Relaxed);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_container_drop_observer_sees_the_committed_slot() -> TestResult {
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_protocol::java::server::play::SlotActionType;

    struct SeeDrop(Arc<Player>, AtomicBool, usize);
    impl EventRwHandler<EntitySpawnEvent> for SeeDrop {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::ITEM.id.to_string() {
                    let screen = self.0.player_screen_handler.try_lock();
                    assert!(screen.as_ref().is_ok_and(|handler| {
                        handler.get_slot(self.2).get_cloned_stack().is_empty()
                    }));
                    self.1.store(true, Ordering::Relaxed);
                }
            })
        }
    }

    for craft_overflow in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, _peer) = java_equipment_watcher(&server, &world)?;
        let craft = Arc::new(SeeCraft::default());
        server
            .plugin_manager
            .register_blocking::<PlayerStatisticIncrementEvent, _>(
                craft.clone(),
                EventPriority::Normal,
                None,
            );
        let (click_slot, checked_slot, action) = {
            let screen = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if craft_overflow {
                screen
                    .get_slot(1)
                    .set_stack(ItemStack::new(1, &Item::OAK_LOG));
                for slot in 9..45 {
                    screen
                        .get_slot(slot)
                        .set_stack(ItemStack::new(64, &Item::STONE));
                }
                screen
                    .get_slot(44)
                    .set_stack(ItemStack::new(63, &Item::OAK_PLANKS));
                let result = screen.get_slot(0);
                result.set_stack(ItemStack::EMPTY.clone());
                assert_eq!(result.get_cloned_stack().item, &Item::OAK_PLANKS);
                assert_eq!(result.get_cloned_stack().item_count, 4);
                (0, 1, SlotActionType::QuickMove)
            } else {
                screen
                    .get_slot(6)
                    .set_stack(ItemStack::new(1, &Item::DIAMOND_CHESTPLATE));
                (6, 6, SlotActionType::Throw)
            }
        };
        let observer = Arc::new(SeeDrop(
            player.clone(),
            AtomicBool::new(false),
            checked_slot,
        ));
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        player.on_slot_click(player_inventory_click(click_slot, action), &server);
        assert!(observer.1.load(Ordering::Relaxed));
        assert_eq!(craft.0.load(Ordering::Relaxed), craft_overflow);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_stonecutter_craft_with_explicit_consume_spends_one_input() -> TestResult {
    use pumpkin_inventory::{
        inventory::Inventory, stonecutter_screen_handler::StonecutterScreenHandler,
    };
    use pumpkin_protocol::{
        bedrock::{network_item::ContainerName, server::item_stack_request::SItemStackRequest},
        serial::PacketRead,
    };
    use pumpkin_util::text::TextComponent;

    // Bedrock 26.65 capture with the copper block to eight cut copper slabs recipe
    // remapped from 1470 to 1497 for protocol 2259. Consume one StonecutterInput[3]
    // and take eight from CreatedOutput[50] to Cursor[0].
    const TAKE: &[u8] = &[
        0x01, 0x35, 0x03, 0x0a, 0x0c, 0xd9, 0x0b, 0x01, 0x05, 0x05, 0x01, 0x35, 0x00, 0x03, 0x9e,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x08, 0x3c, 0x00, 0x32, 0xe5, 0xff, 0xff, 0xff, 0x3b, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff,
    ];
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "StonecutterUser").await?;
    let screen = StonecutterScreenHandler::new(1, player.inventory(), None);
    let input = screen.input_inventory.clone();
    let cursor = screen.get_behaviour().cursor_stack.clone();
    player.open_handled_screen_direct(
        Arc::new(Mutex::new(screen)),
        &TextComponent::text("Stonecutter"),
    );
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    for count in [3, 1] {
        input.set_stack(0, ItemStack::new(count, &Item::COPPER_BLOCK));
        while packets.try_recv().is_ok() {}
        let mut wire = TAKE;
        let request = SItemStackRequest::read(&mut wire)?;
        assert!(wire.is_empty());
        client.handle_item_stack_request(&player, request);
        let remaining = input.get_stack(0);
        assert_eq!(remaining.item_count, count - 1);
        let net_id = (!remaining.is_empty()).then(|| remaining.uid.get());
        let response = read_single_stack_response(&mut packets, -27, 0)?;
        let input_slots: Vec<_> = response
            .into_iter()
            .filter_map(|(container, slot)| {
                (container == ContainerName::StonecutterInput && slot.0 == 3).then_some(slot)
            })
            .collect();
        assert_eq!(input_slots, [(3, 3, count - 1, net_id)]);
        let mut carried = cursor.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(carried.item, &Item::CUT_COPPER_SLAB);
        assert_eq!(carried.item_count, 8);
        *carried = ItemStack::EMPTY.clone();
    }

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_crafting_preview_draws_from_the_paid_output() -> TestResult {
    use pumpkin_inventory::{
        crafting::crafting_screen_handler::CraftingTableScreenHandler,
        screen_handler::SharedScreenHandler,
    };
    use pumpkin_protocol::bedrock::network_item::ContainerName;
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "CraftingUser").await?;
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let sync = &player.screen_handler_sync_handler;
    sync.store_player(player.clone());
    for table in [false, true] {
        let screen: SharedScreenHandler = if table {
            let handler = Arc::new(Mutex::new(CraftingTableScreenHandler::new(
                1,
                player.inventory(),
                None,
            )));
            player.open_handled_screen_direct(handler.clone(), &TextComponent::text("Crafting"));
            handler
        } else {
            player
                .player_screen_handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_behaviour_mut()
                .sync_handler = Some(sync.clone());
            player.player_screen_handler.clone()
        };
        let (input, preview, cursor) = {
            let screen = screen.lock().unwrap_or_else(PoisonError::into_inner);
            (
                screen.get_behaviour().slots[1].clone(),
                screen.get_behaviour().slots[0].clone(),
                screen.get_behaviour().cursor_stack.clone(),
            )
        };
        for (count, paid, overdraw) in [
            (1, true, false),
            (2, true, false),
            (2, true, true),
            (2, false, false),
        ] {
            input.set_stack(ItemStack::new(count, &Item::OAK_LOG));
            preview.set_stack(ItemStack::EMPTY.clone());
            assert_eq!(preview.get_cloned_stack().item, &Item::OAK_PLANKS);
            assert_eq!(preview.get_cloned_stack().item_count, 4);
            while packets.try_recv().is_ok() {}
            client.handle_item_stack_request(&player, craft_preview_request(paid, overdraw));
            assert_eq!(input.get_cloned_stack().item_count, count - 1);
            let mut carried = cursor.lock().unwrap_or_else(PoisonError::into_inner);
            assert_eq!(carried.item, &Item::OAK_PLANKS);
            assert_eq!(carried.item_count, 4);
            let slots = read_single_stack_response(&mut packets, -27, u8::from(overdraw))?;
            if !overdraw {
                assert!(
                    slots.contains(&(ContainerName::Cursor, (0, 0, 4, Some(carried.uid.get()))))
                );
            }
            if count == 2 {
                let (preview, recovered_cursor) = read_crafting_followup(&mut packets, table)?;
                assert_eq!(
                    preview,
                    Some(4),
                    "refreshed crafting preview (table: {table}, paid: {paid}, overdraw: {overdraw})"
                );
                if overdraw {
                    assert_eq!(
                        recovered_cursor,
                        Some((4, Some(carried.uid))),
                        "recovered cursor"
                    );
                }
            }
            *carried = ItemStack::EMPTY.clone();
        }
    }
    world.level.shutdown().await;
    Ok(())
}

fn craft_preview_request(
    paid: bool,
    overdraw: bool,
) -> pumpkin_protocol::bedrock::server::item_stack_request::SItemStackRequest {
    use pumpkin_protocol::bedrock::{
        network_item::{ContainerName, FullContainerName},
        server::item_stack_request::{
            ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo, SItemStackRequest,
        },
    };
    let make_slot = |container_name, slot_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id,
        stack_id: 0,
    };
    let mut actions = Vec::new();
    if paid {
        actions.push(ItemStackRequestAction::CraftRecipe {
            recipe_id: 0u32.into(),
            repetitions: 1,
        });
    }
    let take = |count| ItemStackRequestAction::Take {
        count,
        source: make_slot(ContainerName::CraftingOutputPreview, 50),
        destination: make_slot(ContainerName::Cursor, 0),
    };
    actions.push(take(4));
    if overdraw {
        actions.push(take(1));
    }
    SItemStackRequest {
        requests: vec![ItemStackRequest {
            request_id: (-27).into(),
            actions,
            filter_strings: Vec::new(),
            filter_cause: 0,
        }],
    }
}

type CraftingFollowup = (Option<u16>, Option<(u16, Option<std::num::NonZero<i32>>)>);

fn read_crafting_followup(
    packets: &mut BedrockQueue,
    table: bool,
) -> Result<CraftingFollowup, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{inventory_content::CInventoryContent, inventory_slot::CInventorySlot},
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::inventory_transaction::WINDOW_ID_UI,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    let mut preview = None;
    let mut cursor = None;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut wire = payload.as_ref();
        if i32::from(id) == CInventorySlot::PACKET_ID {
            let window = VarUInt::read(&mut wire)?.0;
            let slot = VarUInt::read(&mut wire)?.0;
            if (window, slot)
                == if table {
                    (1, 0)
                } else {
                    (WINDOW_ID_UI as u32, 50)
                }
            {
                let name = Option::<FullContainerName>::read(&mut wire)?
                    .ok_or("Crafting result container")?;
                assert_eq!(
                    name.container_name,
                    if table {
                        ContainerName::CreatedOutput
                    } else {
                        ContainerName::CraftingOutputPreview
                    }
                );
                let _storage = Option::<NetworkItemStackDescriptor>::read(&mut wire)?;
                preview = Some(NetworkItemStackDescriptor::read(&mut wire)?.stack_size);
            }
        } else if i32::from(id) == CInventoryContent::PACKET_ID
            && VarUInt::read(&mut wire)?.0 == 59
            && VarUInt::read(&mut wire)?.0 == 1
        {
            let item = NetworkItemStackDescriptor::read(&mut wire)?;
            if FullContainerName::read(&mut wire)?.container_name == ContainerName::Cursor {
                cursor = Some((item.stack_size, item.net_id));
            }
        }
    }
    Ok((preview, cursor))
}

type StackResponseSlots = Vec<(
    pumpkin_protocol::bedrock::network_item::ContainerName,
    (u8, u8, u8, Option<i32>),
)>;

fn read_single_stack_response(
    packets: &mut BedrockQueue,
    request_id: i32,
    result: u8,
) -> Result<StackResponseSlots, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        Packet, bedrock::client::item_stack_response::CItemStackResponse, codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let payload = std::iter::from_fn(|| packets.try_recv().ok())
        .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
        .find_map(|(id, payload)| {
            (i32::from(id) == CItemStackResponse::PACKET_ID).then_some(payload)
        })
        .ok_or("Item stack acknowledgement")?;
    let mut wire = payload.as_ref();
    assert_eq!(VarUInt::read(&mut wire)?.0, 1);
    let slots = read_stack_response_entry(&mut wire, request_id, result)?;
    assert!(wire.is_empty());
    Ok(slots)
}

fn read_stack_response_entry(
    wire: &mut &[u8],
    request_id: i32,
    result: u8,
) -> Result<StackResponseSlots, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        bedrock::network_item::FullContainerName,
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };

    assert_eq!(u8::read(wire)?, result, "Request {request_id}");
    assert_eq!(VarInt::read(wire)?.0, request_id);
    let mut slots = Vec::new();
    let has_containers = bool::read(wire)?;
    if result != 0 {
        assert!(
            !has_containers,
            "Failed request {request_id} carried container data"
        );
    }
    if !has_containers {
        return Ok(slots);
    }
    for _ in 0..VarUInt::read(wire)?.0 {
        let container = FullContainerName::read(wire)?;
        for _ in 0..VarUInt::read(wire)?.0 {
            let [requested, slot, amount] = <[u8; 3]>::read(wire)?;
            let stack_id = if bool::read(wire)? {
                Some(VarInt::read(wire)?.0)
            } else {
                None
            };
            String::read(wire)?;
            if bool::read(wire)? {
                String::read(wire)?;
            }
            VarInt::read(wire)?;
            slots.push((
                container.container_name,
                (requested, slot, amount, stack_id),
            ));
        }
    }
    Ok(slots)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_stonecutter_preview_spends_the_paid_output_once() -> TestResult {
    use pumpkin_inventory::{
        inventory::Inventory, stonecutter_screen_handler::StonecutterScreenHandler,
    };
    use pumpkin_protocol::bedrock::{
        network_item::{ContainerName, FullContainerName},
        server::item_stack_request::{
            ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo, SItemStackRequest,
        },
    };
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "StonecutterUser").await?;
    let screen = StonecutterScreenHandler::new(1, player.inventory(), None);
    let input = ItemStack::new(3, &Item::STONE);
    let expected = screen
        .get_available_recipes(&input)
        .first()
        .ok_or("Stonecutting recipe")?
        .assemble();
    let input_inventory = screen.input_inventory.clone();
    let output_inventory = screen.output_inventory.clone();
    input_inventory.set_stack(0, input);
    player.open_handled_screen_direct(
        Arc::new(Mutex::new(screen)),
        &TextComponent::text("Stonecutter"),
    );

    let slot = |container_name, slot_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id,
        stack_id: 0,
    };
    let take = |output, hotbar| ItemStackRequestAction::Take {
        count: expected.item_count,
        source: slot(output, 0),
        destination: slot(ContainerName::HotBar, hotbar),
    };
    let craft = |repetitions| ItemStackRequestAction::CraftRecipe {
        recipe_id: 0.into(),
        repetitions,
    };
    let request = |request_id: i32, actions| SItemStackRequest {
        requests: vec![ItemStackRequest {
            request_id: request_id.into(),
            actions,
            filter_strings: Vec::new(),
            filter_cause: 0,
        }],
    };
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    client.handle_item_stack_request(
        &player,
        request(
            -5,
            vec![craft(4), take(ContainerName::StonecutterResultPreview, 0)],
        ),
    );
    assert_eq!(input_inventory.get_stack(0).item_count, 3);
    assert!(player.inventory().get_slot(0).is_empty());

    client.handle_item_stack_request(
        &player,
        request(
            -3,
            vec![
                craft(1),
                take(ContainerName::StonecutterResultPreview, 0),
                take(ContainerName::CreatedOutput, 1),
            ],
        ),
    );
    assert_eq!(input_inventory.get_stack(0).item_count, 2);
    assert!(player.inventory().get_slot(0).are_equal(&expected));
    assert!(player.inventory().get_slot(1).is_empty());
    assert!(output_inventory.get_stack(0).are_equal(&expected));

    client.handle_item_stack_request(
        &player,
        request(-1, vec![take(ContainerName::StonecutterResultPreview, 1)]),
    );
    assert_eq!(input_inventory.get_stack(0).item_count, 1);
    assert!(player.inventory().get_slot(1).are_equal(&expected));

    check_stonecutter_batch_capacity(&player, &input_inventory, &mut packets)?;
    world.level.shutdown().await;
    Ok(())
}

fn check_stonecutter_batch_capacity(
    player: &Arc<Player>,
    input_inventory: &pumpkin_inventory::inventory::SimpleInventory,
    packets: &mut BedrockQueue,
) -> TestResult {
    use pumpkin_inventory::{
        inventory::Inventory, stonecutter_screen_handler::StonecutterScreenHandler,
    };
    use pumpkin_protocol::bedrock::server::item_stack_request::{
        ItemStackRequest, ItemStackRequestAction, SItemStackRequest,
    };

    let copper = ItemStack::new(32, &Item::COPPER_BLOCK);
    let recipes =
        StonecutterScreenHandler::new(1, player.inventory(), None).get_available_recipes(&copper);
    let recipe_id = recipes
        .iter()
        .position(|recipe| {
            let stack = recipe.assemble();
            stack.item == &Item::CUT_COPPER_SLAB && stack.item_count == 8
        })
        .ok_or("Copper slab recipe")?;
    input_inventory.set_stack(0, copper);
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    for (request_id, repetitions, remaining, result) in [(1, 32, 32, 1), (3, 31, 1, 0)] {
        while packets.try_recv().is_ok() {}

        client.handle_item_stack_request(
            player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: request_id.into(),
                    actions: vec![ItemStackRequestAction::CraftRecipe {
                        recipe_id: (recipe_id as i32).into(),
                        repetitions,
                    }],
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );
        assert_eq!(input_inventory.get_stack(0).item_count, remaining);
        let response = read_single_stack_response(packets, request_id, result)?;
        if result != 0 {
            assert!(response.is_empty());
        }
    }
    Ok(())
}

struct ReplaceAcknowledgedArmor {
    player: Arc<Player>,
    original_response: Mutex<Option<bytes::Bytes>>,
    attached_stale_extra: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ReplaceAcknowledgedArmor {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{Packet, bedrock::client::item_stack_response::CItemStackResponse};

        Box::pin(async move {
            if event.packet_id != CItemStackResponse::PACKET_ID {
                return;
            }
            let original = {
                let mut saved = self
                    .original_response
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let original = saved.clone();
                if original.is_none() {
                    *saved = Some(event.payload.clone());
                }
                original
            };
            if let Some(original) = original {
                event
                    .extra_packets
                    .push((CItemStackResponse::PACKET_ID, original));
                // Neither the old slot data nor a second copy of this fallback should queue.
                event
                    .extra_packets
                    .push((CItemStackResponse::PACKET_ID, event.payload.clone()));
                event.extra_packets.push((
                    CItemStackResponse::PACKET_ID,
                    bytes::Bytes::from_static(&[1, 0, 9, 0]),
                ));
                self.attached_stale_extra.store(true, Ordering::Relaxed);
            } else {
                assert!(
                    self.player
                        .player_screen_handler
                        .try_lock()
                        .map(|screen| {
                            screen
                                .get_slot(6)
                                .set_stack(ItemStack::new(1, &Item::IRON_CHESTPLATE));
                        })
                        .is_ok()
                );
            }
        })
    }
}
fn drop_and_armor_requests(
    stick: &ItemStack,
    chestplate: &ItemStack,
) -> pumpkin_protocol::bedrock::server::item_stack_request::SItemStackRequest {
    use pumpkin_protocol::bedrock::{
        network_item::{ContainerName, FullContainerName},
        server::item_stack_request::{
            ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo, SItemStackRequest,
        },
    };

    let request = |id: i32, name: ContainerName, slot_id, stack: &ItemStack, drop_item| {
        let source = ItemStackRequestSlotInfo {
            container_name: FullContainerName {
                container_name: name,
                dynamic_id: None,
            },
            slot_id,
            stack_id: stack.uid.get(),
        };
        let action = if drop_item {
            ItemStackRequestAction::Drop {
                count: 1,
                source,
                randomly: false,
            }
        } else {
            ItemStackRequestAction::Destroy { count: 1, source }
        };
        ItemStackRequest {
            request_id: id.into(),
            actions: vec![action],
            filter_strings: Vec::new(),
            filter_cause: 0,
        }
    };
    SItemStackRequest {
        requests: vec![
            request(-3, ContainerName::Inventory, 0, stick, true),
            request(-1, ContainerName::Armor, 1, chestplate, false),
        ],
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_stack_requests_reject_a_retired_screen_owner() -> TestResult {
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3, inventory::SimpleInventory,
    };
    use pumpkin_protocol::{
        Packet,
        bedrock::client::{
            inventory_content::CInventoryContent, item_stack_response::CItemStackResponse,
        },
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "FormerMenuOwner").await?;
    attach_personal_screen(&player);
    let stick = ItemStack::new(1, &Item::STICK);
    player.inventory().set_held_item(stick.clone());
    let batch = drop_and_armor_requests(&stick, &ItemStack::new(1, &Item::IRON_CHESTPLATE));

    let chest = create_generic_9x3(
        1,
        player.inventory(),
        Arc::new(SimpleInventory::new(27)),
        player.as_ref(),
    );
    player.open_handled_screen_direct(Arc::new(Mutex::new(chest)), &TextComponent::text("Chest"));
    let owner = player.screen_owner();
    assert!(player.is_active_screen(&owner.handler));
    player.close_handled_screen();
    assert!(!player.is_active_screen(&owner.handler));
    while packets.try_recv().is_ok() {}

    player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .handle_item_stack_request_for_owner(&player, batch, &owner);
    assert_eq!(player.inventory().held_item().uid, stick.uid);

    let mut acknowledged = false;
    let mut resynced = false;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut payload = payload.as_ref();
        if i32::from(id) == CItemStackResponse::PACKET_ID {
            assert!(!acknowledged);
            assert_eq!(VarUInt::read(&mut payload)?.0, 2);
            for id in [-3, -1] {
                assert_eq!(u8::read(&mut payload)?, 1);
                assert_eq!(VarInt::read(&mut payload)?.0, id);
                assert!(!bool::read(&mut payload)?);
            }
            assert!(payload.is_empty());
            acknowledged = true;
        } else if i32::from(id) == CInventoryContent::PACKET_ID
            && VarUInt::read(&mut payload)?.0 == 0
        {
            assert!(acknowledged);
            resynced = true;
        }
    }
    assert!(acknowledged && resynced);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_player_inventory_rejects_a_superseded_acknowledgement() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::client::item_stack_response::CItemStackResponse,
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "InventoryOwner").await?;
    let chestplate = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
    let stick = ItemStack::new(1, &Item::STICK);
    player.inventory().set_held_item(stick.clone());
    attach_armored_screen(&player, &chestplate);
    let observer = Arc::new(ReplaceAcknowledgedArmor {
        player: player.clone(),
        original_response: Mutex::new(None),
        attached_stale_extra: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .handle_item_stack_request(&player, drop_and_armor_requests(&stick, &chestplate));
    assert!(observer.attached_stale_extra.load(Ordering::Relaxed));
    let mut statuses = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CItemStackResponse::PACKET_ID
        {
            let mut data = payload.as_ref();
            for _ in 0..VarUInt::read(&mut data)?.0 {
                let status = u8::read(&mut data)?;
                statuses.push((VarInt::read(&mut data)?.0, status));
                assert!(!bool::read(&mut data)?);
            }
            assert!(data.is_empty());
        }
    }
    assert_eq!(statuses, [(-3, 0), (-1, 1), (-5, 0)]);
    assert!(player.inventory().held_item().is_empty());
    assert!(
        world
            .entities
            .load()
            .iter()
            .any(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
    );
    world.level.shutdown().await;
    Ok(())
}

struct SupersedeInventoryPacket {
    player: Arc<Player>,
    changed: AtomicBool,
    batch_queued: tokio::sync::Notify,
    cursor: bool,
}

struct DropOnInventoryUpdate {
    trigger: i32,
    called: AtomicBool,
}
impl EventRwHandler<PacketSentEvent> for DropOnInventoryUpdate {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.packet_id == self.trigger && !self.called.swap(true, Ordering::Relaxed) {
                let stick = event.player.inventory().held_item();
                assert_eq!(stick.item, &Item::STICK);
                let mut request = drop_and_armor_requests(&stick, &stick);
                request.requests.truncate(1);
                if let Some(client) = event.player.client.bedrock() {
                    client.handle_item_stack_request(&event.player, request);
                }
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_player_inventory_ack_retires_a_pending_slot() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{
                inventory_content::CInventoryContent, inventory_slot::CInventorySlot,
                item_stack_response::CItemStackResponse,
            },
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "InventoryOwner").await?;
    attach_personal_screen(&player);
    player.resync_active_inventory_screen();
    while packets.try_recv().is_ok() {}
    let observer = Arc::new(DropOnInventoryUpdate {
        trigger: CInventorySlot::PACKET_ID,
        called: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let stick = ItemStack::new(1, &Item::STICK);
    let stale = player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .serialize_packet(&CInventorySlot {
            container_id: 0u32.into(),
            slot: 0u32.into(),
            full_container_name: Some(FullContainerName {
                container_name: ContainerName::Inventory,
                dynamic_id: None,
            }),
            storage_item: None,
            item: (&stick).into(),
        })?;

    player.inventory().set_held_item(stick);
    player.sync_inventory_to_client();
    player.sync_inventory_to_client();
    assert!(observer.called.load(Ordering::Relaxed));
    assert!(player.inventory().held_item().is_empty());
    let mut acknowledged = false;
    let mut recovered = false;
    while let Ok(packet) = packets.try_recv() {
        assert_ne!(
            packet.data, stale,
            "acknowledged drop must retire the pending stick"
        );
        if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data) {
            let mut data = data.as_ref();
            if i32::from(id) == CItemStackResponse::PACKET_ID {
                acknowledged = true;
            } else if i32::from(id) == CInventoryContent::PACKET_ID
                && VarUInt::read(&mut data)?.0 == 0
            {
                assert!(acknowledged);
                assert_eq!(VarUInt::read(&mut data)?.0, 36);
                assert_eq!(NetworkItemStackDescriptor::read(&mut data)?.id, 0);
                recovered = true;
            }
        }
    }
    assert!(recovered);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_dropped_inventory_content_is_repaired_on_tick() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{inventory_content::CInventoryContent, inventory_slot::CInventorySlot},
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
        },
        codec::{item_stack_seralizer::ItemStackSerializer, var_uint::VarUInt},
        java::client::play::CSetPlayerInventory,
        serial::PacketRead,
    };

    struct ReplaceSlotWithStaleContents {
        stack: ItemStack,
        contents: bytes::Bytes,
        fired: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for ReplaceSlotWithStaleContents {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CInventorySlot::PACKET_ID
                    && !self.fired.swap(true, Ordering::Relaxed)
                {
                    event.player.inventory().set_held_item(self.stack.clone());
                    event
                        .extra_packets
                        .push((CInventoryContent::PACKET_ID, self.contents.clone()));
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "InventoryViewer").await?;
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let sync = &player.screen_handler_sync_handler;
    sync.store_player(player.clone());
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour_mut()
        .sync_handler = Some(sync.clone());
    let original = ItemStack::new(1, &Item::STICK);
    player.inventory().set_held_item(original.clone());
    player.resync_active_inventory_screen();
    while packets.try_recv().is_ok() {}

    let mut stale_slots = vec![NetworkItemStackDescriptor::default(); 36];
    stale_slots[0] = NetworkItemStackDescriptor::from(&original);
    let stale_contents = client.serialize_packet(&CInventoryContent {
        container_id: 0u32.into(),
        slots: stale_slots,
        full_container_name: FullContainerName {
            container_name: ContainerName::Inventory,
            dynamic_id: None,
        },
        storage_item: NetworkItemStackDescriptor::default(),
    })?;
    let (_, payload) = crate::net::bedrock::split_raw_packet(&stale_contents)
        .ok_or("Serialized inventory contents")?;
    let replacement = ItemStack::new(2, &Item::CARROT);
    let observer = Arc::new(ReplaceSlotWithStaleContents {
        stack: replacement.clone(),
        contents: payload,
        fired: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    let serializer = ItemStackSerializer::from(original);
    player.try_send_slot_set_packet(&CSetPlayerInventory::new(0.into(), &serializer));
    assert!(observer.fired.load(Ordering::Relaxed));
    assert!(
        packets.try_recv().is_err(),
        "stale slot and extra must both be suppressed"
    );

    player.tick(&server);
    let mut held = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventoryContent::PACKET_ID
        {
            let mut wire = payload.as_ref();
            if VarUInt::read(&mut wire)?.0 == 0 {
                assert_eq!(VarUInt::read(&mut wire)?.0, 36);
                let stack = NetworkItemStackDescriptor::read(&mut wire)?;
                held.push((stack.id, stack.stack_size, stack.net_id));
            }
        }
    }
    let expected = NetworkItemStackDescriptor::from(&replacement);
    assert_eq!(held, [(expected.id, 2, Some(replacement.uid))]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_container_resync_covers_appended_inventory_and_owns_cursor() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_content::CInventoryContent, network_item::NetworkItemStackDescriptor,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "ContainerUser").await?;
    let (stick, cursor) = prepare_bedrock_chest(&player);
    player.resync_player_inventory_screen();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventoryContent::PACKET_ID
        {
            assert_ne!(VarUInt::read(&mut data.as_ref())?.0, 59);
        }
    }

    player.resync_active_inventory_screen();
    let mut ids = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, data)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventoryContent::PACKET_ID
        {
            let mut data = data.as_ref();
            let window = VarUInt::read(&mut data)?.0;
            let count = VarUInt::read(&mut data)?.0;
            match window {
                0 => {
                    assert_eq!(count, 36);
                    let held = NetworkItemStackDescriptor::read(&mut data)?;
                    assert_eq!(
                        held.net_id.map(std::num::NonZero::get),
                        Some(stick.uid.get())
                    );
                }
                1 => assert_eq!(count, 27),
                59 => {
                    assert_eq!(count, 1);
                    let carried = NetworkItemStackDescriptor::read(&mut data)?;
                    assert_eq!(
                        carried.net_id.map(std::num::NonZero::get),
                        Some(cursor.uid.get())
                    );
                }
                _ => continue,
            }
            ids.push(window);
        }
    }
    assert_eq!(ids, [1, 0, 59]);
    world.level.shutdown().await;
    Ok(())
}

impl EventRwHandler<PacketSentEvent> for SupersedeInventoryPacket {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::java::client::play::{CSetContainerSlot, CSetCursorItem};

        Box::pin(async move {
            let id = if self.cursor {
                CSetCursorItem::to_id(CURRENT_MC_VERSION)
            } else {
                CSetContainerSlot::to_id(CURRENT_MC_VERSION)
            };
            if event.packet_id == id && !self.changed.swap(true, Ordering::Relaxed) {
                // A concurrent sync can invalidate the pending slot batch and force
                // a full resync on the next tick. Exercise the already queued batch.
                self.batch_queued.notified().await;
                let stack = ItemStack::new(1, &Item::DIAMOND);
                if self.cursor {
                    let handler = self
                        .player
                        .player_screen_handler
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    *handler
                        .get_behaviour()
                        .cursor_stack
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner) = stack;
                } else {
                    self.player
                        .inventory()
                        .set_stack_in_hand(pumpkin_util::Hand::Left, stack);
                }
                self.player.sync_inventory_to_client();
            }
        })
    }
}

#[derive(Default)]
struct ObservedInventory {
    content: Vec<u16>,
    physical_slots: Vec<(i32, u16)>,
    container_slots: Vec<(i32, i16, u16)>,
    cursors: Vec<u16>,
    slots: Vec<u16>,
}

async fn read_inventory_screen(
    peer: tokio::io::DuplexStream,
) -> Result<ObservedInventory, Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::{
            client::play::{
                CKeepAlive, CSetContainerContent, CSetContainerSlot, CSetCursorItem,
                CSetPlayerInventory,
            },
            packet_decoder::TCPNetworkDecoder,
        },
    };
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let mut observed = ObservedInventory::default();
        loop {
            let packet = decoder.get_raw_packet().await?;
            let mut payload = packet.payload.as_ref();
            if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) && payload.get_i64_be()? == 73 {
                return Ok(observed);
            }
            if packet.id == CSetContainerContent::to_id(CURRENT_MC_VERSION) {
                let _window = payload.get_container_id(&CURRENT_MC_VERSION)?;
                let _revision = payload.get_var_int()?;
                let count = payload.get_var_int()?.0;
                observed.content = (0..count)
                    .map(|_| {
                        ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)
                            .map(|stack| stack.0.item.id)
                    })
                    .collect::<Result<_, _>>()?;
            } else if packet.id == CSetCursorItem::to_id(CURRENT_MC_VERSION) {
                let stack =
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                observed.cursors.push(stack.0.item.id);
            } else if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION)
                || packet.id == CSetContainerSlot::to_id(CURRENT_MC_VERSION)
            {
                let destination = if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION) {
                    Err(payload.get_var_int()?.0)
                } else {
                    let window = payload.get_container_id(&CURRENT_MC_VERSION)?.0;
                    payload.get_var_int()?;
                    Ok((window, payload.get_i16_be()?))
                };
                let stack =
                    ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                observed.slots.push(stack.0.item.id);
                match destination {
                    Ok((window, slot)) => {
                        observed
                            .container_slots
                            .push((window, slot, stack.0.item.id));
                    }
                    Err(slot) => observed.physical_slots.push((slot, stack.0.item.id)),
                }
            }
        }
    })
    .await?
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_shared_container_acknowledges_status_and_refreshes_slots() -> TestResult {
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3,
        inventory::{Inventory, SimpleInventory},
    };
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_content::CInventoryContent,
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::item_stack_request::{
                ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                SItemStackRequest,
            },
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "ChestUser").await?;
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    let storage = Arc::new(SimpleInventory::new(27));
    let stack = ItemStack::new(2, &Item::STICK);
    storage.set_stack(0, stack.clone());
    let chest = create_generic_9x3(1, player.inventory(), storage.clone(), player.as_ref());
    player.open_handled_screen_direct(Arc::new(Mutex::new(chest)), &TextComponent::text("Chest"));
    while packets.try_recv().is_ok() {}
    let slot = |container_name, stack_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id: 0,
        stack_id,
    };
    player
        .client
        .bedrock()
        .ok_or("Bedrock client")?
        .handle_item_stack_request(
            &player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: (-27).into(),
                    actions: vec![ItemStackRequestAction::Take {
                        count: 1,
                        source: slot(ContainerName::LevelEntity, stack.uid.get()),
                        destination: slot(ContainerName::Cursor, 0),
                    }],
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );
    assert_eq!(storage.get_stack(0).item_count, 1);
    assert!(read_single_stack_response(&mut packets, -27, 0)?.is_empty());
    let mut chest_counts = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventoryContent::PACKET_ID
        {
            let mut data = payload.as_ref();
            if VarUInt::read(&mut data)?.0 == 1 {
                assert_eq!(VarUInt::read(&mut data)?.0, 27);
                chest_counts.push(NetworkItemStackDescriptor::read(&mut data)?.stack_size);
            }
        }
    }
    assert_eq!(chest_counts, [1]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_writer_preserves_slot_batches_and_nested_cursor_changes() -> TestResult {
    use pumpkin_protocol::java::client::play::CKeepAlive;

    for cursor in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, peer) = java_equipment_watcher(&server, &world)?;
        attach_personal_screen(&player);
        player.resync_active_inventory_screen();

        let listener = Arc::new(SupersedeInventoryPacket {
            player: player.clone(),
            changed: AtomicBool::new(false),
            batch_queued: tokio::sync::Notify::new(),
            cursor,
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
        if cursor {
            let handler = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *handler
                .get_behaviour()
                .cursor_stack
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = ItemStack::new(1, &Item::STONE);
        } else {
            player
                .inventory()
                .set_held_item(ItemStack::new(1, &Item::STONE));
            player
                .inventory()
                .set_slot(1, ItemStack::new(1, &Item::DIRT));
        }
        player.sync_inventory_to_client();
        listener.batch_queued.notify_one();
        java_writer_fence(player.client.java().ok_or("Java player")?).await?;
        assert!(listener.changed.load(Ordering::Relaxed));
        assert!(
            player
                .client
                .java()
                .ok_or("Java player")?
                .try_send_packet(&CKeepAlive::new(73))
        );
        let observed = read_inventory_screen(peer).await?;
        if cursor {
            assert_eq!(observed.cursors, [Item::STONE.id, Item::DIAMOND.id]);
        } else {
            for (slot, item) in [
                (36, Item::STONE.id),
                (37, Item::DIRT.id),
                (45, Item::DIAMOND.id),
            ] {
                assert!(
                    observed.container_slots.contains(&(0, slot, item)),
                    "missing slot {slot} with item {item} in {:?}",
                    observed.container_slots
                );
            }
        }
        world.level.shutdown().await;
    }
    Ok(())
}

struct ReplaceDuringHandUpdate {
    player: Arc<Player>,
    direct: bool,
    called: AtomicBool,
}

impl EventRwHandler<PacketSentEvent> for ReplaceDuringHandUpdate {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{
            codec::item_stack_seralizer::ItemStackSerializer,
            java::client::play::{CSetContainerSlot, CSetPlayerInventory},
        };
        Box::pin(async move {
            let targeted = if self.direct {
                event.packet_id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION)
            } else {
                let mut payload = event.payload.as_ref();
                event.packet_id == CSetContainerSlot::to_id(CURRENT_MC_VERSION)
                    && payload
                        .get_container_id(&CURRENT_MC_VERSION)
                        .is_ok_and(|id| id.0 == 1)
                    && payload.get_var_int().is_ok()
                    && payload.get_i16_be().is_ok_and(|slot| slot == 54)
            };
            if !targeted || self.called.swap(true, Ordering::Relaxed) {
                return;
            }
            let new = ItemStack::new(1, &Item::DIAMOND);
            self.player.inventory().set_held_item(new.clone());
            self.player.sync_hand_slot(0, new);
            // A stale physical update must fail validation before it can enter the FIFO.
            let stale = ItemStackSerializer::from(ItemStack::new(1, &Item::DIRT));
            self.player
                .try_send_slot_set_packet(&CSetPlayerInventory::new(0.into(), &stale));
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_writer_orders_reentrant_hand_updates_and_rejects_stale_slots() -> TestResult {
    use pumpkin_protocol::java::client::play::CKeepAlive;

    for direct in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, peer) = java_equipment_watcher(&server, &world)?;
        attach_personal_screen(&player);
        if !direct {
            attach_chest(&player, ItemStack::EMPTY.clone());
        }
        player.resync_player_inventory_screen();
        if !direct {
            player.resync_active_inventory_screen();
        }
        let observer = Arc::new(ReplaceDuringHandUpdate {
            player: player.clone(),
            direct,
            called: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        let old = ItemStack::new(1, &Item::STONE);
        player.inventory().set_held_item(old.clone());
        if direct {
            player.sync_hand_slot(0, old);
        } else {
            player.sync_inventory_to_client();
        }
        java_writer_fence(player.client.java().ok_or("Java player")?).await?;
        assert!(observer.called.load(Ordering::Relaxed));
        assert_eq!(player.inventory().held_item().item, &Item::DIAMOND);
        assert!(
            player
                .client
                .java()
                .ok_or("Java player")?
                .try_send_packet(&CKeepAlive::new(73))
        );
        let observed = read_inventory_screen(peer).await?;
        let mut expected = Vec::new();
        if direct {
            expected.push((0, Item::STONE.id));
        } else {
            assert!(observed.container_slots.contains(&(1, 54, Item::STONE.id)));
        }
        expected.push((0, Item::DIAMOND.id));
        assert_eq!(observed.physical_slots, expected);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_container_ack_retires_a_personal_snapshot() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{
                inventory_content::CInventoryContent, item_stack_response::CItemStackResponse,
            },
            network_item::NetworkItemStackDescriptor,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "ContainerUser").await?;
    let (stick, _) = prepare_bedrock_chest(&player);

    player.resync_active_inventory_screen();
    while packets.try_recv().is_ok() {}
    let observer = Arc::new(DropOnInventoryUpdate {
        trigger: CInventoryContent::PACKET_ID,
        called: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    player.resync_player_inventory_screen();
    assert!(observer.called.load(Ordering::Relaxed));
    assert!(player.inventory().held_item().is_empty());
    player.send_player_screen_updates();
    let mut acknowledged = false;
    let mut main = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, bytes)) = crate::net::bedrock::split_raw_packet(&packet.data) {
            let mut data = bytes.as_ref();
            if i32::from(id) == CItemStackResponse::PACKET_ID {
                acknowledged = true;
            } else if i32::from(id) == CInventoryContent::PACKET_ID
                && VarUInt::read(&mut data)?.0 == 0
            {
                assert_eq!(VarUInt::read(&mut data)?.0, 36);
                let held = NetworkItemStackDescriptor::read(&mut data)?;
                main.push((
                    acknowledged,
                    held.id,
                    held.net_id.map(std::num::NonZero::get),
                ));
            }
        }
    }
    assert!(acknowledged);
    assert_eq!(main.last(), Some(&(true, 0, None)));
    assert!(
        main.iter()
            .all(|(after, _, uid)| !after || *uid != Some(stick.uid.get())),
        "older personal snapshot restored the dropped item after chest acknowledgement"
    );
    world.level.shutdown().await;
    Ok(())
}

const LEGACY_DROP_CHEST: usize = 38;
struct RefillArmor(
    Arc<pumpkin_inventory::player::player_inventory::PlayerInventory>,
    AtomicBool,
);
impl EventRwHandler<crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent>
    for RefillArmor
{
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_type == EntityType::ITEM.id.to_string() {
                assert!(self.0.get_slot(LEGACY_DROP_CHEST).is_empty());
                self.0
                    .set_slot(LEGACY_DROP_CHEST, ItemStack::new(1, &Item::IRON_CHESTPLATE));
                self.1.store(true, Ordering::Relaxed);
            }
        })
    }
}

fn read_legacy_armor_drop_reply(
    refill: bool,
    packets: impl Iterator<Item = bytes::Bytes>,
) -> Result<(usize, Option<i32>), Box<dyn std::error::Error>> {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{
                inventory_content::CInventoryContent, item_stack_response::CItemStackResponse,
            },
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::inventory_transaction::WINDOW_ID_ARMOUR,
        },
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };

    let mut replies = 0;
    let mut final_uid = None;
    for packet in packets {
        let Some((id, bytes)) = crate::net::bedrock::split_raw_packet(&packet) else {
            continue;
        };
        let mut data = bytes.as_ref();
        if i32::from(id) == CItemStackResponse::PACKET_ID {
            replies += 1;
            assert_eq!(VarUInt::read(&mut data)?.0, 1);
            assert_eq!(u8::read(&mut data)?, u8::from(refill));
            assert_eq!(VarInt::read(&mut data)?.0, -1);
            if bool::read(&mut data)? {
                assert!(!refill);
                assert_eq!(VarUInt::read(&mut data)?.0, 1);
                assert_eq!(
                    FullContainerName::read(&mut data)?.container_name,
                    ContainerName::Armor
                );
            } else {
                assert!(refill);
            }
        } else if i32::from(id) == CInventoryContent::PACKET_ID
            && VarUInt::read(&mut data)?.0 == WINDOW_ID_ARMOUR as u32
        {
            assert_eq!(VarUInt::read(&mut data)?.0, 4);
            NetworkItemStackDescriptor::read(&mut data)?;
            final_uid = NetworkItemStackDescriptor::read(&mut data)?
                .net_id
                .map(std::num::NonZero::get);
        }
    }
    Ok((replies, final_uid))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_player_inventory_legacy_drop_checks_armor_and_reentry() -> TestResult {
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_protocol::bedrock::server::inventory_transaction::{
        LegacySetItemSlot, NormalTransactionData, SInventoryTransaction, TransactionData,
        WINDOW_ID_ARMOUR,
    };

    for refill in [false, true] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, mut packets) = bedrock_player(&server, &world, "ItemDropper").await?;
        let listener = Arc::new(RefillArmor(
            player.inventory().clone(),
            AtomicBool::new(false),
        ));
        if refill {
            server
                .plugin_manager
                .register_blocking::<EntitySpawnEvent, _>(
                    listener.clone(),
                    EventPriority::Normal,
                    None,
                );
        }
        attach_personal_screen(&player);
        player.inventory().set_slot(
            LEGACY_DROP_CHEST,
            ItemStack::new(1, &Item::DIAMOND_CHESTPLATE),
        );
        player
            .client
            .bedrock()
            .ok_or("Bedrock client")?
            .handle_inventory_action(
                &player,
                SInventoryTransaction {
                    legacy_request_id: (-1).into(),
                    legacy_set_item_slots: vec![LegacySetItemSlot {
                        container_id: WINDOW_ID_ARMOUR as u8,
                        slots: vec![1],
                    }],
                    has_value: false,
                    actions: vec![],
                    transaction_type: 0u32.into(),
                    transaction_data: TransactionData::Normal(NormalTransactionData),
                },
            );
        assert_eq!(listener.1.load(Ordering::Relaxed), refill);
        let (replies, final_uid) = read_legacy_armor_drop_reply(
            refill,
            std::iter::from_fn(|| packets.try_recv().ok().map(|packet| packet.data)),
        )?;
        assert_eq!(replies, 1);
        assert_eq!(
            final_uid,
            refill.then(|| player.inventory().get_slot(LEGACY_DROP_CHEST).uid.get())
        );
        world.level.shutdown().await;
    }
    Ok(())
}

struct ReplaceFallbackSource(AtomicBool);

impl EventRwHandler<crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent> for ReplaceFallbackSource {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if !self.0.swap(true, Ordering::Relaxed) {
                event
                    .player
                    .inventory()
                    .set_slot(0, ItemStack::new(1, &Item::STICK));
            }
        })
    }
}

fn bedrock_click_block(
    position: pumpkin_util::math::position::BlockPos,
    source: &ItemStack,
    hotbar: i32,
) -> pumpkin_protocol::bedrock::server::inventory_transaction::SInventoryTransaction {
    use pumpkin_protocol::bedrock::{
        network_item::NetworkItemDescriptor,
        server::inventory_transaction::{
            HandSlot, SInventoryTransaction, TransactionData, UseItemTransactionData,
        },
    };
    SInventoryTransaction {
        legacy_request_id: 0.into(),
        legacy_set_item_slots: Vec::new(),
        has_value: false,
        actions: Vec::new(),
        transaction_type: 2u32.into(),
        transaction_data: TransactionData::UseItem(UseItemTransactionData {
            action_type: 0.into(),
            trigger_type: 0,
            block_position: position,
            block_face: 1,
            hot_bar_slot: hotbar.into(),
            hand: HandSlot::Mainhand,
            item_in_hand: NetworkItemDescriptor::from(source),
            item_in_hand_network_id: Some(source.uid),
            player_position: CENTER.to_f32_lossy(),
            click_position: Vector3::new(0.5, 1.0, 0.5),
            block_runtime_id: 0u32.into(),
            client_prediction: 0,
            client_cooldown_state: 0,
        }),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_block_use_reports_a_break_in_the_offhand() -> TestResult {
    use pumpkin_data::{Block, data_component_impl::EquipmentSlot, entity_status::EntityStatus};
    use pumpkin_protocol::{
        bedrock::server::inventory_transaction::{HandSlot, TransactionData},
        java::{
            client::play::{CEntityStatus, CKeepAlive},
            packet_decoder::TCPNetworkDecoder,
        },
    };
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (watcher, peer) = java_equipment_watcher(&server, &world)?;
    let watcher_client = watcher.client.java().ok_or("Java watcher")?;
    let (player, _packets) = bedrock_player(&server, &world, "BlockItemUser").await?;
    let actor: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&actor, &world);
    world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or("Player tracker")?
        .add_pairing(&watcher);
    let pos = BlockPos::new(8, 63, 8);
    world.set_block_state(
        &pos,
        Block::JUKEBOX.default_state.id,
        pumpkin_world::world::BlockFlags::NOTIFY_ALL,
    );

    let mut tool = ItemStack::new(1, &Item::FLINT_AND_STEEL);
    tool.set_damage(tool.get_max_damage().ok_or("Flint and steel durability")? - 1);
    let inventory = player.inventory();
    let offhand = inventory
        .equipment_slot_index(&EquipmentSlot::OFF_HAND)
        .ok_or("Offhand slot")?;
    inventory.set_slot(offhand, tool.clone());
    assert!(watcher_client.try_send_packet(&CKeepAlive::new(72)));
    let mut request = bedrock_click_block(pos, &tool, 0);
    let TransactionData::UseItem(data) = &mut request.transaction_data else {
        return Err("Expected click-block transaction".into());
    };
    data.hand = HandSlot::Offhand;
    player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .handle_inventory_action(&player, request);

    assert!(inventory.get_slot(offhand).is_empty());
    assert!(watcher_client.try_send_packet(&CKeepAlive::new(73)));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 72).await?;
    let break_statuses = [
        EntityStatus::MainhandBreak,
        EntityStatus::OffhandBreak,
        EntityStatus::HeadBreak,
        EntityStatus::ChestBreak,
        EntityStatus::LegsBreak,
        EntityStatus::FeetBreak,
        EntityStatus::BodyBreak,
        EntityStatus::SaddleBreak,
    ]
    .map(|status| status as u8);
    let mut updates = Vec::new();
    for packet in read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, 73).await? {
        let mut payload = packet.payload.as_ref();
        if packet.id == CEntityStatus::to_id(CURRENT_MC_VERSION)
            && payload.get_i32_be()? == player.entity_id()
        {
            let status = payload.get_u8()?;
            if break_statuses.contains(&status) {
                updates.push(status);
            }
        }
    }
    assert_eq!(updates, [EntityStatus::OffhandBreak as u8]);
    world.level.shutdown().await;
    Ok(())
}

fn predict_bedrock_source_consumption(
    mut request: pumpkin_protocol::bedrock::server::inventory_transaction::SInventoryTransaction,
    before: &ItemStack,
    legacy: bool,
) -> pumpkin_protocol::bedrock::server::inventory_transaction::SInventoryTransaction {
    use pumpkin_protocol::{
        bedrock::{
            network_item::NetworkItemDescriptor,
            server::inventory_transaction::{
                InventoryAction, LegacySetItemSlot, TransactionData, WINDOW_ID_INVENTORY,
            },
        },
        codec::var_int::VarInt,
    };
    if let TransactionData::UseItem(data) = &mut request.transaction_data {
        data.client_prediction = 1;
    }
    if legacy {
        request.legacy_request_id = VarInt(-1);
        request.legacy_set_item_slots.push(LegacySetItemSlot {
            container_id: 28, // HotBar
            slots: vec![0],
        });
        return request;
    }
    request.actions.push(InventoryAction {
        source_type: 0,
        window_id: Some(WINDOW_ID_INVENTORY),
        source_flags: None,
        inventory_slot: 0,
        old_item: NetworkItemDescriptor::from(before),
        new_item: NetworkItemDescriptor::from(ItemStack::EMPTY),
    });
    request
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_block_insertions_reject_a_replaced_source_stack() -> TestResult {
    use crate::block::entities::{
        decorated_pot::DecoratedPotBlockEntity, jukebox::JukeboxBlockEntity,
    };
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::Block;
    use pumpkin_inventory::Inventory;
    use pumpkin_protocol::codec::var_int::VarInt;
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::JUKEBOX.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::DECORATED_POT.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (jukebox_pos, pot_pos) = (BlockPos::new(8, 63, 8), BlockPos::new(9, 63, 8));
    let jukebox = Arc::new(JukeboxBlockEntity::new(jukebox_pos));
    let pot = Arc::new(DecoratedPotBlockEntity::new(pot_pos));
    world.add_block_entity(jukebox.clone());
    world.add_block_entity(pot.clone());
    let (player, mut packets) = bedrock_player(&server, &world, "BlockItemUser").await?;
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let inventory = player.inventory();
    inventory.set_selected_slot(0);

    let apple = ItemStack::new(1, &Item::APPLE);
    inventory.set_slot(0, apple.clone());
    while packets.try_recv().is_ok() {}
    let mut unchanged = bedrock_click_block(jukebox_pos, &apple, 0);
    unchanged.legacy_request_id = VarInt(-1);
    client.handle_inventory_action(&player, unchanged);
    assert!(read_single_stack_response(&mut packets, -1, 0)?.is_empty());
    assert_eq!(inventory.get_slot(0).uid, apple.uid);
    assert!(jukebox.get_the_item().is_empty());

    let listener = Arc::new(ReplaceFallbackSource(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    client.handle_inventory_action(&player, bedrock_click_block(jukebox_pos, &apple, 0));
    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(inventory.get_slot(0).item, &Item::STICK);

    for (position, item) in [
        (jukebox_pos, &Item::MUSIC_DISC_CAT),
        (pot_pos, &Item::STONE),
    ] {
        let destination_is_empty = || {
            if position == pot_pos {
                pot.get_stack(0).is_empty()
            } else {
                jukebox.get_the_item().is_empty()
            }
        };
        assert!(destination_is_empty());
        let stale = ItemStack::new(1, item);
        let replacement = ItemStack::new(1, item);
        assert_ne!(stale.uid, replacement.uid);
        inventory.set_slot(0, replacement.clone());
        for legacy in [false, true] {
            while packets.try_recv().is_ok() {}
            client.handle_inventory_action(
                &player,
                predict_bedrock_source_consumption(
                    bedrock_click_block(position, &stale, 0),
                    &stale,
                    legacy,
                ),
            );
            assert_eq!(
                inventory.get_slot(0).uid,
                replacement.uid,
                "legacy: {legacy}"
            );
            assert!(destination_is_empty());
            assert_bedrock_source_correction(&mut packets, &replacement)?;
        }
        client.handle_inventory_action(&player, bedrock_click_block(position, &replacement, 1));
        assert_eq!(inventory.get_slot(0).uid, replacement.uid);
        assert_eq!(inventory.get_slot(0).item_count, 1);
        assert!(destination_is_empty());
        client.handle_inventory_action(
            &player,
            predict_bedrock_source_consumption(
                bedrock_click_block(position, &replacement, 0),
                &replacement,
                position == pot_pos,
            ),
        );
        assert!(inventory.get_slot(0).is_empty());
    }
    assert_eq!(jukebox.get_the_item().item, &Item::MUSIC_DISC_CAT);
    assert_eq!(pot.get_stack(0).item, &Item::STONE);
    assert_eq!(pot.get_stack(0).item_count, 1);
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

fn assert_bedrock_source_correction(
    packets: &mut BedrockQueue,
    replacement: &ItemStack,
) -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_slot::CInventorySlot,
            network_item::{FullContainerName, NetworkItemStackDescriptor},
            server::inventory_transaction::WINDOW_ID_INVENTORY,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let expected = NetworkItemStackDescriptor::from(replacement);
    let mut slots = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) != CInventorySlot::PACKET_ID {
            continue;
        }

        let mut wire = payload.as_ref();
        let container_id = VarUInt::read(&mut wire)?.0;
        let slot = VarUInt::read(&mut wire)?.0;
        let _container = Option::<FullContainerName>::read(&mut wire)?;
        let _storage = Option::<NetworkItemStackDescriptor>::read(&mut wire)?;
        let item = NetworkItemStackDescriptor::read(&mut wire)?;
        assert!(wire.is_empty());
        if container_id == WINDOW_ID_INVENTORY as u32 {
            slots.push((slot, item.id, item.net_id, item.stack_size));
        }
    }
    assert_eq!(
        slots,
        [(
            0,
            expected.id,
            Some(replacement.uid),
            u16::from(replacement.item_count)
        )]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_ordinary_placement_requires_the_original_source_and_mode() -> TestResult {
    use crate::plugin::api::events::block::block_place::BlockPlaceEvent;
    use pumpkin_data::Block;
    use pumpkin_util::{GameMode, math::position::BlockPos, permission::PermissionLvl};
    use std::sync::atomic::AtomicUsize;

    struct ChangeSource(AtomicUsize);

    impl EventRwHandler<BlockPlaceEvent> for ChangeSource {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                match self.0.fetch_add(1, Ordering::Relaxed) {
                    0 => event
                        .player
                        .inventory()
                        .set_slot(0, ItemStack::new(2, &Item::DIRT)),
                    1 => event.player.inventory().set_selected_slot(1),
                    2 => assert!(event.player.set_gamemode(GameMode::Spectator)),
                    3 => assert!(event.player.set_gamemode(GameMode::Creative)),
                    _ => {}
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let support = BlockPos::new(10, 63, 8);
    let target = BlockPos::new(10, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(10, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _packets) = bedrock_player(&server, &world, "BlockItemUser").await?;
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let inventory = player.inventory();
    player.permission_lvl.store(PermissionLvl::Four);
    let listener = Arc::new(ChangeSource(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<BlockPlaceEvent, _>(listener.clone(), EventPriority::Normal, None);
    for attempt in 0..5 {
        player.set_gamemode(GameMode::Survival);
        inventory.set_selected_slot(0);
        let dirt = ItemStack::new(2, &Item::DIRT);
        inventory.set_slot(0, dirt.clone());
        assert_eq!(world.get_block(&target), &Block::AIR);
        let request = bedrock_click_block(support, &dirt, 0);
        let request = if attempt == 4 {
            predict_bedrock_source_consumption(request, &dirt, false)
        } else {
            request
        };
        client.handle_inventory_action(&player, request);
        assert_eq!(listener.0.load(Ordering::Relaxed), attempt + 1);
        let remaining = inventory.get_slot(0);
        assert_eq!(remaining.uid != dirt.uid, attempt == 0);
        if attempt == 4 {
            assert_eq!(world.get_block(&target), &Block::DIRT);
            assert_eq!(remaining.item_count, 1);
        } else {
            assert_eq!(world.get_block(&target), &Block::AIR);
            assert_eq!(remaining.item_count, 2);
        }
    }
    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_placement_debits_when_a_callback_changes_the_clicked_block() -> TestResult {
    use crate::plugin::api::events::block::block_place::BlockPlaceEvent;
    use crate::world::BlockFlags;
    use pumpkin_data::Block;
    use pumpkin_util::math::position::BlockPos;

    struct ReplaceSupport(BlockPos, AtomicBool);

    impl EventRwHandler<BlockPlaceEvent> for ReplaceSupport {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.1.store(true, Ordering::Relaxed);
                event.player.world().set_block_state(
                    &self.0,
                    Block::STONE.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let support = BlockPos::new(10, 63, 8);
    let target = BlockPos::new(10, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(10, 63, 8, Block::JUKEBOX.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _packets) = bedrock_player(&server, &world, "BlockItemUser").await?;
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    assert_eq!(world.get_block(&target), &Block::AIR);
    let listener = Arc::new(ReplaceSupport(support, AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<BlockPlaceEvent, _>(listener.clone(), EventPriority::Normal, None);
    // The generated spawn can overlap these coordinates on some seeds.
    player
        .permission_lvl
        .store(pumpkin_util::permission::PermissionLvl::Four);
    let dirt = ItemStack::new(2, &Item::DIRT);
    inventory.set_slot(0, dirt.clone());
    client.handle_inventory_action(&player, bedrock_click_block(support, &dirt, 0));
    assert!(listener.1.load(Ordering::Relaxed));
    assert_eq!(world.get_block(&support), &Block::STONE);
    assert_eq!(world.get_block(&target), &Block::DIRT);
    assert_eq!(inventory.get_slot(0).item_count, 1);
    assert_eq!(inventory.get_slot(0).uid, dirt.uid);

    client.clear_player();
    client.close().await;
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_placement_uses_the_physical_source_snapshot_after_hand_selection_changes()
-> TestResult {
    use crate::{
        block::entities::decorated_pot::DecoratedPotBlockEntity,
        plugin::api::events::block::block_place::BlockPlaceEvent,
    };
    use pumpkin_data::{Block, BlockDirection, data_component_impl::PotDecorationsImpl};
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::{math::position::BlockPos, permission::PermissionLvl};

    struct SelectSource(AtomicBool);

    impl EventRwHandler<BlockPlaceEvent> for SelectSource {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPlaceEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.store(true, Ordering::Relaxed);
                event.player.inventory().set_selected_slot(0);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let support = BlockPos::new(8, 63, 8);
    let target = BlockPos::new(8, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _peer) = java_player(&server, &world, "BlockItemUser")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));
    player.permission_lvl.store(PermissionLvl::Four);
    let inventory = player.inventory();

    let decorations = PotDecorationsImpl {
        back: Some(ItemStack::new(1, &Item::ARCHER_POTTERY_SHERD)),
        ..Default::default()
    };
    let mut source = ItemStack::new(2, &Item::DECORATED_POT);
    source.set_data_component(decorations.clone());
    let mut temporary_hand = ItemStack::new(2, &Item::DECORATED_POT);
    temporary_hand.set_data_component(PotDecorationsImpl {
        back: Some(ItemStack::new(1, &Item::FLOW_POTTERY_SHERD)),
        ..Default::default()
    });
    inventory.set_slot(0, source.clone());
    inventory.set_slot(1, temporary_hand.clone());
    inventory.set_selected_slot(1);
    assert_eq!(inventory.held_item().uid, temporary_hand.uid);
    assert_eq!(world.get_block(&target), &Block::AIR);

    let listener = Arc::new(SelectSource(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<BlockPlaceEvent, _>(listener.clone(), EventPriority::Normal, None);
    let mut remainder = source.clone();
    remainder.decrement(1);
    let placement = server
        .block_registry
        .place_block_with_commit(
            &player,
            &Block::DECORATED_POT,
            &server,
            &SUseItemOn {
                hand: 0.into(),
                position: support,
                face: 1.into(),
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: 1.into(),
            },
            support,
            BlockDirection::Up,
            Some(&source),
            || {
                inventory.get_selected_slot() == 0
                    && inventory.replace_slot_if_same(0, &source, remainder.clone())
            },
        )
        .map_err(|error| format!("pot placement failed: {error:?}"))?;
    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(placement.map(|(position, _)| position), Some(target));
    assert_eq!(inventory.get_slot(0).uid, source.uid);
    assert_eq!(inventory.get_slot(0).item_count, 1);
    assert_eq!(inventory.get_slot(1).uid, temporary_hand.uid);
    assert_eq!(inventory.get_slot(1).item_count, 2);
    let entity = world
        .get_block_entity(&target)
        .ok_or("missing placed pot")?;
    let pot = entity
        .as_any()
        .downcast_ref::<DecoratedPotBlockEntity>()
        .ok_or("unexpected entity type at pot position")?;
    assert_eq!(pot.get_decorations(), decorations);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_on_foot_inserts_block_items_from_the_physical_slot() -> TestResult {
    use crate::block::entities::{
        decorated_pot::DecoratedPotBlockEntity, jukebox::JukeboxBlockEntity,
    };
    use pumpkin_data::Block;
    use pumpkin_inventory::Inventory;
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::math::position::BlockPos;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let position = BlockPos::new(8, 63, 8);
    let pot_position = BlockPos::new(9, 63, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(8, 63, 8, Block::JUKEBOX.default_state.id);
    chunk.set_block_absolute_y(9, 63, 8, Block::DECORATED_POT.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let jukebox = Arc::new(JukeboxBlockEntity::new(position));
    world.add_block_entity(jukebox.clone());
    let pot = Arc::new(DecoratedPotBlockEntity::new(pot_position));
    world.add_block_entity(pot.clone());
    let (player, _peer) = java_player(&server, &world, "BlockItemUser")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_slot(0, ItemStack::new(1, &Item::MUSIC_DISC_CAT));
    let other = ItemStack::new(1, &Item::STICK);
    inventory.set_slot(1, other.clone());
    let client = player.client.java().ok_or("Java client")?;
    let click = SUseItemOn {
        hand: 0.into(),
        position,
        face: 1.into(),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: 1.into(),
    };
    client.handle_use_item_on(&player, &click, &server)?;
    assert!(inventory.get_slot(0).is_empty());
    assert_eq!(inventory.get_slot(1).uid, other.uid);
    assert_eq!(jukebox.get_the_item().item, &Item::MUSIC_DISC_CAT);
    assert!(jukebox.is_playing());

    let stone = ItemStack::new(2, &Item::STONE);
    inventory.set_slot(0, stone.clone());
    let pot_click = SUseItemOn {
        position: pot_position,
        sequence: 2.into(),
        ..click
    };
    client.handle_use_item_on(&player, &pot_click, &server)?;
    let remainder = inventory.get_slot(0);
    assert_eq!(remainder.uid, stone.uid);
    assert_eq!(remainder.item, &Item::STONE);
    assert_eq!(remainder.item_count, 1);
    assert_eq!(pot.get_stack(0).item, &Item::STONE);
    assert_eq!(pot.get_stack(0).item_count, 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_air_use_rechecks_the_stack_after_the_statistic_listener() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_slot(0, ItemStack::new(1, &Item::APPLE));
    player.hunger_manager.level.store(10);
    let listener = Arc::new(ReplaceFallbackSource(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    player
        .client
        .java()
        .ok_or("Java client")?
        .handle_use_item(&player, &main_hand_use(1), &server);
    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(player.inventory().get_slot(0).item, &Item::STICK);
    assert!(
        player
            .living_entity
            .item_in_use
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_air_use_preserves_post_statistic_cooldown_and_successor() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_util::Hand;

    struct ChangeUse {
        start_successor: bool,
        fired: AtomicBool,
    }
    impl EventRwHandler<PlayerStatisticIncrementEvent> for ChangeUse {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.fired.swap(true, Ordering::Relaxed) {
                    return;
                }
                if self.start_successor {
                    let shield = event.player.inventory().get_stack_in_hand(Hand::Left);
                    event
                        .player
                        .living_entity
                        .set_active_hand(Hand::Left, shield, 61_200);
                } else {
                    event
                        .player
                        .start_cooldown(Item::APPLE.registry_key.to_owned(), 40);
                }
            })
        }
    }

    for (start_successor, expected) in [(false, None), (true, Some(Hand::Left))] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, _peer) = java_equipment_watcher(&server, &world)?;
        player.hunger_manager.level.store(10);
        player
            .inventory()
            .set_held_item(ItemStack::new(1, &Item::APPLE));
        player
            .inventory()
            .set_stack_in_hand(Hand::Left, ItemStack::new(1, &Item::SHIELD));
        let observer = Arc::new(ChangeUse {
            start_successor,
            fired: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking::<PlayerStatisticIncrementEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        player.client.java().ok_or("Java client")?.handle_use_item(
            &player,
            &main_hand_use(1),
            &server,
        );
        assert!(observer.fired.load(Ordering::Relaxed));
        assert_eq!(
            *player
                .living_entity
                .active_hand
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            expected
        );
        assert_eq!(
            player.is_on_cooldown(Item::APPLE.registry_key),
            !start_successor
        );
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_click_cannot_commit_to_a_reopened_personal_screen() -> TestResult {
    use crate::plugin::player::inventory_interact::InventoryClickEvent;
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3, inventory::SimpleInventory,
    };
    use pumpkin_protocol::java::server::play::SlotActionType;
    use pumpkin_util::text::TextComponent;

    struct OpenAndClose(Arc<Player>, AtomicBool);

    impl EventRwHandler<InventoryClickEvent> for OpenAndClose {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut InventoryClickEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !self.1.swap(true, Ordering::Relaxed) {
                    self.0.open_handled_screen_direct(
                        Arc::new(Mutex::new(create_generic_9x3(
                            1,
                            self.0.inventory(),
                            Arc::new(SimpleInventory::new(27)),
                            self.0.as_ref(),
                        ))),
                        &TextComponent::text("Chest"),
                    );
                    self.0.close_handled_screen();
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::DIRT));
    let observer = Arc::new(OpenAndClose(player.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<InventoryClickEvent, _>(observer.clone(), EventPriority::Normal, None);

    player.on_slot_click(player_inventory_click(36, SlotActionType::Pickup), &server);
    assert!(observer.1.load(Ordering::Relaxed));
    assert_eq!(player.inventory().held_item().item_count, 1);
    assert_eq!(player.inventory().held_item().item, &Item::DIRT);

    player.on_slot_click(player_inventory_click(36, SlotActionType::Pickup), &server);
    assert!(player.inventory().held_item().is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "Exercises a partial batch and decodes both acknowledgements and the recovery."
)]
async fn bedrock_partial_batch_preserves_the_earlier_success() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{
                inventory_content::CInventoryContent, item_stack_response::CItemStackResponse,
            },
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::item_stack_request::{
                ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                SItemStackRequest,
            },
        },
        codec::{var_int::VarInt, var_uint::VarUInt},
        serial::PacketRead,
    };

    struct FillHotbarDuringAck(ItemStack, AtomicBool);
    impl EventRwHandler<PacketSentEvent> for FillHotbarDuringAck {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CItemStackResponse::PACKET_ID
                    && !self.1.swap(true, Ordering::Relaxed)
                {
                    event.player.inventory().set_slot(0, self.0.clone());
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "BatchPlayer").await?;
    let stick = ItemStack::new(1, &Item::STICK);
    player.inventory().set_slot(1, stick.clone());
    attach_personal_screen(&player);
    player.resync_active_inventory_screen();
    while packets.try_recv().is_ok() {}

    let replacement = ItemStack::new(1, &Item::DIAMOND);
    let observer = Arc::new(FillHotbarDuringAck(
        replacement.clone(),
        AtomicBool::new(false),
    ));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

    let slot = |name, slot_id, stack_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name: name,
            dynamic_id: None,
        },
        slot_id,
        stack_id,
    };
    let request = |id: i32, actions| ItemStackRequest {
        request_id: id.into(),
        actions,
        filter_strings: Vec::new(),
        filter_cause: 0,
    };
    let hotbar = || slot(ContainerName::HotBar, 0, stick.uid.get());
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    client.handle_item_stack_request(
        &player,
        SItemStackRequest {
            requests: vec![
                request(
                    -3,
                    vec![ItemStackRequestAction::Swap {
                        slot1: slot(ContainerName::HotBar, 1, stick.uid.get()),
                        slot2: slot(ContainerName::HotBar, 0, 0),
                    }],
                ),
                request(
                    -1,
                    vec![
                        ItemStackRequestAction::Swap {
                            slot1: hotbar(),
                            slot2: slot(ContainerName::Cursor, 0, 0),
                        },
                        ItemStackRequestAction::Destroy {
                            count: 1,
                            source: hotbar(),
                        },
                    ],
                ),
            ],
        },
    );

    assert!(observer.1.load(Ordering::Relaxed));
    assert_eq!(player.inventory().get_slot(0).uid, replacement.uid);
    assert!(player.inventory().get_slot(1).is_empty());
    assert_eq!(
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_behaviour()
            .cursor_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .uid,
        stick.uid,
    );
    let mut acknowledged = false;
    let mut hotbar_recovered = false;
    let mut cursor_recovered = false;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        if i32::from(id) == CItemStackResponse::PACKET_ID {
            let mut payload = payload.as_ref();
            assert_eq!(VarUInt::read(&mut payload)?.0, 2);
            for (status, request_id) in [(0, -3), (1, -1)] {
                assert_eq!(u8::read(&mut payload)?, status);
                assert_eq!(VarInt::read(&mut payload)?.0, request_id);
                assert!(!bool::read(&mut payload)?);
            }
            acknowledged = true;
        } else if i32::from(id) == CInventoryContent::PACKET_ID && acknowledged {
            let mut payload = payload.as_ref();
            match VarUInt::read(&mut payload)?.0 {
                0 => {
                    assert_eq!(VarUInt::read(&mut payload)?.0, 36);
                    let hotbar = NetworkItemStackDescriptor::read(&mut payload)?;
                    assert_eq!(hotbar.net_id, Some(replacement.uid));
                    assert_eq!(NetworkItemStackDescriptor::read(&mut payload)?.id, 0);
                    hotbar_recovered = true;
                }
                59 => {
                    assert_eq!(VarUInt::read(&mut payload)?.0, 1);
                    let cursor = NetworkItemStackDescriptor::read(&mut payload)?;
                    assert_eq!(cursor.net_id, Some(stick.uid));
                    assert_eq!(cursor.stack_size, 1);
                    cursor_recovered = true;
                }
                _ => {}
            }
        }
    }
    assert!(hotbar_recovered && cursor_recovered);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "Drives the request handler and checks both client queues."
)]
async fn bedrock_mine_block_does_not_republish_a_direct_hand_write() -> TestResult {
    use pumpkin_data::data_component_impl::EquipmentSlot;
    use pumpkin_inventory::{
        inventory::Inventory,
        slot::{NormalSlot, Slot},
    };
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::item_stack_response::CItemStackResponse,
            network_item::{ContainerName, FullContainerName},
            server::item_stack_request::{
                ItemStackRequest, ItemStackRequestAction, SItemStackRequest,
            },
        },
        codec::{var_int::VarInt, var_uint::VarUInt},
        java::client::play::CKeepAlive,
        serial::PacketRead,
    };

    struct ChangeOnRead(NormalSlot, std::sync::Weak<Player>, ItemStack, AtomicBool);
    impl Slot for ChangeOnRead {
        fn get_inventory(&self) -> Arc<dyn Inventory> {
            self.0.get_inventory()
        }

        fn get_index(&self) -> usize {
            self.0.get_index()
        }

        fn set_id(&self, id: usize) {
            self.0.set_id(id);
        }

        fn mark_dirty(&self) {
            self.0.mark_dirty();
        }

        fn get_cloned_stack(&self) -> ItemStack {
            if !self.3.swap(true, Ordering::Relaxed)
                && let Some(player) = self.1.upgrade()
            {
                player
                    .inventory()
                    .set_slot(self.get_index(), self.2.clone());
                player
                    .living_entity
                    .send_equipment_changes(&[(EquipmentSlot::MAIN_HAND, self.2.clone())]);
            }
            self.0.get_cloned_stack()
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "InventoryOwner").await?;
    let (watcher, peer) = java_equipment_watcher(&server, &world)?;
    let actor: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&actor, &world);
    world
        .entity_tracker
        .get_tracked_entity(player.entity_id())
        .ok_or("Player tracker")?
        .add_pairing(&watcher);
    let original = ItemStack::new(1, &Item::STICK);
    let replacement = ItemStack::new(2, &Item::CARROT);
    player.inventory().set_selected_slot(0);
    player.inventory().set_slot(0, original.clone());
    let slot = Arc::new(ChangeOnRead(
        NormalSlot::new(player.inventory().clone(), 0),
        Arc::downgrade(&player),
        replacement.clone(),
        AtomicBool::new(false),
    ));
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour_mut()
        .slots[36] = slot.clone();
    assert_eq!(player.inventory().held_item().uid, original.uid);
    while packets.try_recv().is_ok() {}
    player
        .client
        .bedrock()
        .ok_or("Bedrock client")?
        .handle_item_stack_request(
            &player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: (-3).into(),
                    actions: vec![ItemStackRequestAction::MineBlock {
                        hotbar_slot: 0.into(),
                        predicted_durability: 0.into(),
                        stack_id: original.uid.get().into(),
                    }],
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );
    assert!(slot.3.load(Ordering::Relaxed));
    let response = std::iter::from_fn(|| packets.try_recv().ok())
        .filter_map(|packet| crate::net::bedrock::split_raw_packet(&packet.data))
        .find(|(id, _)| i32::from(*id) == CItemStackResponse::PACKET_ID)
        .ok_or("MineBlock response")?
        .1;
    let mut payload = response.as_ref();
    assert_eq!(VarUInt::read(&mut payload)?.0, 1);
    assert_eq!(u8::read(&mut payload)?, 0);
    assert_eq!(VarInt::read(&mut payload)?.0, -3);
    assert!(bool::read(&mut payload)?);
    assert_eq!(VarUInt::read(&mut payload)?.0, 1);
    assert_eq!(
        FullContainerName::read(&mut payload)?.container_name,
        ContainerName::HotBar
    );
    assert_eq!(VarUInt::read(&mut payload)?.0, 1);
    assert_eq!(u8::read(&mut payload)?, 0);
    assert_eq!(u8::read(&mut payload)?, 0);
    assert_eq!(u8::read(&mut payload)?, 2);
    assert!(bool::read(&mut payload)?);
    assert_eq!(VarInt::read(&mut payload)?.0, replacement.uid.get());

    let client = watcher.client.java().ok_or("Java watcher")?;
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    let (updates, _) = read_equipment_updates(peer, player.entity_id()).await?;
    let hands = updates
        .into_iter()
        .filter(|(slot, stack)| {
            *slot == EquipmentSlot::MAIN_HAND.discriminant() && stack.item == replacement.item
        })
        .count();
    assert_eq!(hands, 1);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_failed_stack_request_resends_its_partial_writes() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{
                inventory_content::CInventoryContent, item_stack_response::CItemStackResponse,
            },
            network_item::{ContainerName, NetworkItemStackDescriptor},
            server::inventory_transaction::WINDOW_ID_ARMOUR,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "InventoryOwner").await?;
    let stick = ItemStack::new(1, &Item::STICK);
    let chestplate = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
    player.inventory().set_held_item(stick.clone());
    attach_armored_screen(&player, &chestplate);
    player.resync_active_inventory_screen();
    while packets.try_recv().is_ok() {}

    let mut batch = drop_and_armor_requests(&stick, &chestplate);
    let mut duplicate = drop_and_armor_requests(&stick, &chestplate);
    let duplicate_destroy = duplicate.requests[1].actions.remove(0);
    batch.requests[1].actions.push(duplicate_destroy);
    player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .handle_item_stack_request(&player, batch);

    assert!(player.inventory().held_item().is_empty());
    assert!(
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_slot(6)
            .get_stack()
            .is_empty()
    );
    let mut acknowledged_failure = false;
    let mut resynced_armor = false;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut payload = payload.as_ref();
        if i32::from(id) == CItemStackResponse::PACKET_ID {
            assert_eq!(VarUInt::read(&mut payload)?.0, 2);
            assert_eq!(
                read_stack_response_entry(&mut payload, -3, 0)?,
                [(ContainerName::Inventory, (0, 0, 0, None))]
            );
            assert!(read_stack_response_entry(&mut payload, -1, 1)?.is_empty());
            assert!(payload.is_empty());
            acknowledged_failure = true;
        } else if i32::from(id) == CInventoryContent::PACKET_ID
            && VarUInt::read(&mut payload)?.0 == WINDOW_ID_ARMOUR as u32
        {
            assert!(acknowledged_failure);
            assert_eq!(VarUInt::read(&mut payload)?.0, 4);
            NetworkItemStackDescriptor::read(&mut payload)?;
            assert_eq!(NetworkItemStackDescriptor::read(&mut payload)?.id, 0);
            resynced_armor = true;
        }
    }
    assert!(resynced_armor);
    world.level.shutdown().await;
    Ok(())
}

const INVENTORY_CONTENTION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

struct ContendDuringAcknowledgement {
    start: std::sync::mpsc::Sender<()>,
    locked: Mutex<std::sync::mpsc::Receiver<()>>,
    release: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    attempts: AtomicU32,
}

impl EventRwHandler<PacketSentEvent> for ContendDuringAcknowledgement {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        use pumpkin_protocol::{Packet, bedrock::client::item_stack_response::CItemStackResponse};

        Box::pin(async move {
            if event.packet_id != CItemStackResponse::PACKET_ID {
                return;
            }
            if self.attempts.fetch_add(1, Ordering::Relaxed) == 0 {
                assert!(self.start.send(()).is_ok());
                assert!(
                    self.locked
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .recv_timeout(INVENTORY_CONTENTION_WAIT)
                        .is_ok()
                );
            } else if let Some(release) = self
                .release
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take()
            {
                assert!(release.send(()).is_ok());
            }
        })
    }
}

fn stage_acknowledgement_contention(
    server: &Server,
    inventory: Arc<pumpkin_inventory::player::player_inventory::PlayerInventory>,
) -> (
    Arc<ContendDuringAcknowledgement>,
    std::thread::JoinHandle<bool>,
) {
    use std::sync::mpsc;

    let (start, started) = mpsc::channel();
    let (ready, locked) = mpsc::channel();
    let (release, released) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        if started.recv_timeout(INVENTORY_CONTENTION_WAIT).is_err() {
            return false;
        }
        let _main = inventory
            .main_inventory
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        ready.send(()).is_ok() && released.recv_timeout(INVENTORY_CONTENTION_WAIT).is_ok()
    });
    let observer = Arc::new(ContendDuringAcknowledgement {
        start,
        locked: Mutex::new(locked),
        release: Mutex::new(Some(release)),
        attempts: AtomicU32::new(0),
    });
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
    (observer, worker)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_busy_acknowledgement_resyncs_on_tick() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::{
                inventory_content::CInventoryContent, item_stack_response::CItemStackResponse,
            },
            network_item::NetworkItemStackDescriptor,
            server::inventory_transaction::WINDOW_ID_ARMOUR,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    fn chestplate_id(
        id: u16,
        mut payload: &[u8],
    ) -> Result<Option<i16>, Box<dyn std::error::Error>> {
        if i32::from(id) != CInventoryContent::PACKET_ID
            || VarUInt::read(&mut payload)?.0 != WINDOW_ID_ARMOUR as u32
        {
            return Ok(None);
        }
        assert_eq!(VarUInt::read(&mut payload)?.0, 4);
        NetworkItemStackDescriptor::read(&mut payload)?;
        Ok(Some(NetworkItemStackDescriptor::read(&mut payload)?.id))
    }

    fn chestplate_ids(packets: &mut BedrockQueue) -> Result<Vec<i16>, Box<dyn std::error::Error>> {
        let mut ids = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && let Some(chestplate) = chestplate_id(id, &payload)?
            {
                ids.push(chestplate);
            }
        }
        Ok(ids)
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "InventoryOwner").await?;
    let chestplate = ItemStack::new(1, &Item::DIAMOND_CHESTPLATE);
    attach_armored_screen(&player, &chestplate);
    player.resync_active_inventory_screen();
    assert!(matches!(chestplate_ids(&mut packets)?.as_slice(), [id] if *id != 0));

    let (observer, worker) = stage_acknowledgement_contention(&server, player.inventory().clone());
    let mut request = drop_and_armor_requests(ItemStack::EMPTY, &chestplate);
    request.requests.remove(0);
    player
        .client
        .bedrock()
        .ok_or("Bedrock player")?
        .handle_item_stack_request(&player, request);
    assert!(matches!(worker.join(), Ok(true)));
    assert_eq!(observer.attempts.load(Ordering::Relaxed), 2);

    let mut successes = 0;
    while let Ok(packet) = packets.try_recv() {
        let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data) else {
            continue;
        };
        let mut payload = payload.as_ref();
        if i32::from(id) == CItemStackResponse::PACKET_ID {
            assert_eq!(VarUInt::read(&mut payload)?.0, 1);
            assert!(read_stack_response_entry(&mut payload, -1, 0)?.is_empty());
            assert!(payload.is_empty());
            successes += 1;
        }
        assert!(chestplate_id(id, payload)?.is_none());
    }
    assert_eq!(successes, 1);

    // Releasing storage alone should be enough for the next tick to deliver the armor.
    player.tick(&server);
    assert_eq!(chestplate_ids(&mut packets)?, [0]);
    assert!(
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_slot(6)
            .get_stack()
            .is_empty()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_drop_resends_a_superseded_cursor() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_content::CInventoryContent, network_item::NetworkItemStackDescriptor,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    struct SupersedeDropCursor {
        original: ItemStack,
        replacement: ItemStack,
        replaced: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for SupersedeDropCursor {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                let mut payload = event.payload.as_ref();
                if event.packet_id != CInventoryContent::PACKET_ID
                    || !VarUInt::read(&mut payload).is_ok_and(|id| id.0 == 59)
                    || !VarUInt::read(&mut payload).is_ok_and(|count| count.0 == 1)
                    || !NetworkItemStackDescriptor::read(&mut payload)
                        .is_ok_and(|item| item.net_id == Some(self.original.uid))
                    || self.replaced.swap(true, Ordering::Relaxed)
                {
                    return;
                }
                let cursor = event
                    .player
                    .player_screen_handler
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_behaviour()
                    .cursor_stack
                    .clone();
                *cursor.lock().unwrap_or_else(PoisonError::into_inner) = self.replacement.clone();
                event.player.resync_active_inventory_screen();
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "ItemDropper").await?;
    player
        .inventory()
        .set_held_item(ItemStack::new(2, &Item::STICK));
    attach_personal_screen(&player);
    player.resync_active_inventory_screen();
    while packets.try_recv().is_ok() {}

    let observer = Arc::new(SupersedeDropCursor {
        original: ItemStack::new(1, &Item::STICK),
        replacement: ItemStack::new(1, &Item::DIAMOND),
        replaced: AtomicBool::new(false),
    });
    let cursor = player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour()
        .cursor_stack
        .clone();
    *cursor.lock().unwrap_or_else(PoisonError::into_inner) = observer.original.clone();
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);

    player.drop_held_item(false);
    assert!(observer.replaced.load(Ordering::Relaxed));
    assert_eq!(player.inventory().held_item().item_count, 1);
    let mut cursors = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventoryContent::PACKET_ID
        {
            let mut payload = payload.as_ref();
            if VarUInt::read(&mut payload)?.0 == 59 {
                assert_eq!(VarUInt::read(&mut payload)?.0, 1);
                cursors.push(NetworkItemStackDescriptor::read(&mut payload)?.net_id);
            }
        }
    }
    assert_eq!(cursors, [Some(observer.replacement.uid)]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_block_fallback_rejects_a_hotbar_change_in_the_interact_callback() -> TestResult {
    use crate::plugin::player::player_interact_event::PlayerInteractEvent;
    use pumpkin_data::Block;
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::math::position::BlockPos;

    struct SelectOtherSlot(AtomicBool);
    impl EventRwHandler<PlayerInteractEvent> for SelectOtherSlot {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if !self.0.swap(true, Ordering::Relaxed) {
                    event.player.inventory().set_selected_slot(1);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let support = BlockPos::new(9, 63, 8);
    let target = BlockPos::new(9, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    chunk.set_block_absolute_y(9, 63, 8, Block::STONE.default_state.id);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _peer) = java_player(&server, &world, "BlockItemUser")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    // The generated spawn can overlap these coordinates on some seeds.
    player
        .permission_lvl
        .store(pumpkin_util::permission::PermissionLvl::Four);
    let dirt = ItemStack::new(2, &Item::DIRT);
    let stick = ItemStack::new(1, &Item::STICK);
    inventory.set_slot(0, dirt.clone());
    inventory.set_slot(1, stick.clone());
    let listener = Arc::new(SelectOtherSlot(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(listener.clone(), EventPriority::Normal, None);

    let client = player.client.java().ok_or("Java client")?;
    let mut click = SUseItemOn {
        hand: 0.into(),
        position: support,
        face: 1.into(),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: 1.into(),
    };
    client.handle_use_item_on(&player, &click, &server)?;
    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(inventory.get_selected_slot(), 1);
    assert_eq!(inventory.get_slot(0).uid, dirt.uid);
    assert_eq!(inventory.get_slot(0).item_count, 2);
    assert_eq!(inventory.get_slot(1).uid, stick.uid);
    assert_eq!(world.get_block(&target), &Block::AIR);

    inventory.set_selected_slot(0);
    click.sequence = 2.into();
    client.handle_use_item_on(&player, &click, &server)?;
    assert_eq!(inventory.get_slot(0).item_count, 1);
    assert_eq!(inventory.get_slot(1).uid, stick.uid);
    assert_eq!(world.get_block(&target), &Block::DIRT);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_block_use_revalidates_the_target_after_each_callback() -> TestResult {
    use crate::plugin::{
        api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent,
        player::player_interact_event::PlayerInteractEvent,
    };
    use pumpkin_data::Block;
    use pumpkin_protocol::java::server::play::SUseItemOn;
    use pumpkin_util::math::position::BlockPos;
    use pumpkin_world::world::BlockFlags;

    struct ReplaceDetector {
        position: BlockPos,
        replace_during_statistic: AtomicBool,
        interacted: AtomicBool,
    }

    impl EventRwHandler<PlayerStatisticIncrementEvent> for ReplaceDetector {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.replace_during_statistic.load(Ordering::Relaxed) {
                    event.player.world().set_block_state(
                        &self.position,
                        Block::STONE.default_state.id,
                        BlockFlags::NOTIFY_ALL,
                    );
                }
            })
        }
    }
    impl EventRwHandler<PlayerInteractEvent> for ReplaceDetector {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.interacted.store(true, Ordering::Relaxed);
                event.player.world().set_block_state(
                    &self.position,
                    Block::STONE.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let position = BlockPos::new(9, 63, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    world.level.loaded_chunks.insert(Vector2::new(0, 0), chunk);
    let (player, _peer) = java_player(&server, &world, "BlockItemUser")?;
    player.get_entity().set_pos(Vector3::new(8.5, 64.0, 7.5));
    let listener = Arc::new(ReplaceDetector {
        position,
        replace_during_statistic: AtomicBool::new(true),
        interacted: AtomicBool::new(false),
    });
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(listener.clone(), EventPriority::Normal, None);

    let client = player.client.java().ok_or("Java client")?;
    for (sequence, replace_during_statistic) in [(1, true), (2, false)] {
        listener
            .replace_during_statistic
            .store(replace_during_statistic, Ordering::Relaxed);
        world.set_block_state(
            &position,
            Block::DAYLIGHT_DETECTOR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert_eq!(world.get_block(&position), &Block::DAYLIGHT_DETECTOR);
        client.handle_use_item_on(
            &player,
            &SUseItemOn {
                hand: 0.into(),
                position,
                face: 1.into(),
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: sequence.into(),
            },
            &server,
        )?;
        assert_eq!(
            listener.interacted.load(Ordering::Relaxed),
            !replace_during_statistic
        );
        assert_eq!(world.get_block(&position), &Block::STONE);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_drop_updates_the_menu_opened_by_its_listener() -> TestResult {
    use crate::plugin::api::events::player::player_drop_item::PlayerDropItemEvent;
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3, inventory::SimpleInventory,
        screen_handler::SharedScreenHandler,
    };
    use pumpkin_protocol::java::client::play::CKeepAlive;
    use pumpkin_util::text::TextComponent;

    struct OpenChest(Arc<Player>, SharedScreenHandler, AtomicBool);
    impl EventRwHandler<PlayerDropItemEvent> for OpenChest {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerDropItemEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0
                    .open_handled_screen_direct(self.1.clone(), &TextComponent::text("Chest"));
                self.2.store(true, Ordering::Relaxed);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, peer) = java_equipment_watcher(&server, &world)?;
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    player.inventory().set_selected_slot(0);
    player
        .inventory()
        .set_held_item(ItemStack::new(1, &Item::STICK));
    let chest: SharedScreenHandler = Arc::new(Mutex::new(create_generic_9x3(
        1,
        player.inventory(),
        Arc::new(SimpleInventory::new(27)),
        player.as_ref(),
    )));
    let observer = Arc::new(OpenChest(
        player.clone(),
        chest.clone(),
        AtomicBool::new(false),
    ));
    server
        .plugin_manager
        .register_blocking::<PlayerDropItemEvent, _>(observer.clone(), EventPriority::Normal, None);

    player.drop_held_item(false);
    assert!(observer.2.load(Ordering::Relaxed));
    assert!(player.is_active_screen(&chest));
    assert!(player.inventory().held_item().is_empty());
    assert!(
        player
            .client
            .java()
            .ok_or("Java player")?
            .try_send_packet(&CKeepAlive::new(73))
    );
    let observed = read_inventory_screen(peer).await?;
    assert_eq!(observed.content.get(54), Some(&Item::STICK.id));
    assert_eq!(observed.slots, [Item::AIR.id]);
    assert_eq!(observed.container_slots, [(1, 54, Item::AIR.id)]);
    world.level.shutdown().await;
    Ok(())
}

struct ReplaceDropStack(ItemStack);
impl EventRwHandler<crate::plugin::api::events::player::player_drop_item::PlayerDropItemEvent>
    for ReplaceDropStack
{
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut crate::plugin::api::events::player::player_drop_item::PlayerDropItemEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            event.player.inventory().set_held_item(self.0.clone());
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_rejected_drop_forces_a_hotbar_correction() -> TestResult {
    use crate::plugin::api::events::player::player_drop_item::PlayerDropItemEvent;
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::{
            client::play::{CKeepAlive, CSetContainerContent},
            packet_decoder::TCPNetworkDecoder,
        },
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, peer) = java_equipment_watcher(&server, &world)?;
    let sync = player.screen_handler_sync_handler.clone();
    sync.store_player(player.clone());
    let original = ItemStack::new(2, &Item::STICK);
    let replacement = ItemStack::new(2, &Item::STICK);
    assert_ne!(original.uid, replacement.uid);
    player.inventory().set_selected_slot(0);
    player.inventory().set_held_item(original.clone());
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour_mut()
        .sync_handler = Some(sync);
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .set_received_stack(36, original);
    server
        .plugin_manager
        .register_blocking::<PlayerDropItemEvent, _>(
            Arc::new(ReplaceDropStack(replacement.clone())),
            EventPriority::Normal,
            None,
        );

    player.drop_held_item(false);
    assert_eq!(player.inventory().held_item().uid, replacement.uid);
    assert!(
        player
            .client
            .java()
            .ok_or("Java player")?
            .try_send_packet(&CKeepAlive::new(73))
    );
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let correction: Option<ItemStack> =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut hotbar = None;
            loop {
                let packet = decoder.get_raw_packet().await?;
                if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                    return Ok::<_, Box<dyn std::error::Error>>(hotbar);
                }
                if packet.id == CSetContainerContent::to_id(CURRENT_MC_VERSION) {
                    let mut payload = packet.payload.as_ref();
                    assert_eq!(payload.get_container_id(&CURRENT_MC_VERSION)?.0, 0);
                    let _revision = payload.get_var_int()?;
                    assert!(payload.get_var_int()?.0 > 36);
                    for _ in 0..=36 {
                        hotbar = Some(
                            ItemStackSerializer::read_with_version(
                                &mut payload,
                                &CURRENT_MC_VERSION,
                            )?
                            .0
                            .into_owned(),
                        );
                    }
                }
            }
        })
        .await??;
    let correction = correction.ok_or("Missing forced window-0 correction")?;
    assert_eq!(correction.item, &Item::STICK);
    assert_eq!(correction.item_count, 2);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rejected_drop_resends_the_replacement_stack() -> TestResult {
    use crate::plugin::api::events::player::player_drop_item::PlayerDropItemEvent;
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_slot::CInventorySlot,
            network_item::{FullContainerName, NetworkItemStackDescriptor},
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "ItemDropper").await?;
    let original = ItemStack::new(2, &Item::STICK);
    let replacement = ItemStack::new(2, &Item::STICK);
    assert_ne!(original.uid, replacement.uid);
    assert!(original.are_equal(&replacement));
    player.inventory().set_selected_slot(0);
    player.inventory().set_held_item(original);
    server
        .plugin_manager
        .register_blocking::<PlayerDropItemEvent, _>(
            Arc::new(ReplaceDropStack(replacement.clone())),
            EventPriority::Normal,
            None,
        );
    while packets.try_recv().is_ok() {}

    player.drop_held_item(false);
    assert_eq!(player.inventory().held_item().uid, replacement.uid);
    let mut corrections = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventorySlot::PACKET_ID
        {
            let mut payload = payload.as_ref();
            if VarUInt::read(&mut payload)?.0 == 0 && VarUInt::read(&mut payload)?.0 == 0 {
                Option::<FullContainerName>::read(&mut payload)?;
                Option::<NetworkItemStackDescriptor>::read(&mut payload)?;
                let stack = NetworkItemStackDescriptor::read(&mut payload)?;
                corrections.push((stack.net_id, stack.stack_size));
            }
        }
    }
    assert_eq!(corrections, [(Some(replacement.uid), 2)]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_beacon_sync_uses_the_final_payment_in_the_batch() -> TestResult {
    use crate::block::entities::beacon::BeaconBlockEntity;
    use pumpkin_inventory::{Inventory, beacon_screen_handler::create_beacon_handler};
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_slot::CInventorySlot,
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::item_stack_request::{
                ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                SItemStackRequest,
            },
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    use pumpkin_util::{math::position::BlockPos, text::TextComponent};

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "BeaconUser").await?;
    let client = player.client.bedrock().ok_or("Bedrock player")?;
    let beacon = Arc::new(BeaconBlockEntity::new(BlockPos::new(8, 63, 8)));
    beacon.set_stack(0, ItemStack::new(1, &Item::GOLD_INGOT));
    let refill = ItemStack::new(1, &Item::IRON_INGOT);
    let menu = create_beacon_handler(1, player.inventory(), beacon.clone());
    *menu
        .get_behaviour()
        .cursor_stack
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = refill.clone();
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    player.open_handled_screen_direct(Arc::new(Mutex::new(menu)), &TextComponent::text("Beacon"));
    while packets.try_recv().is_ok() {}

    let slot = |container_name, stack_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id: 0,
        stack_id,
    };
    client.handle_item_stack_request(
        &player,
        SItemStackRequest {
            requests: vec![ItemStackRequest {
                request_id: (-3).into(),
                actions: vec![
                    ItemStackRequestAction::BeaconPayment {
                        primary_effect_id: 0.into(),
                        secondary_effect_id: 0.into(),
                    },
                    ItemStackRequestAction::Place {
                        count: 1,
                        source: slot(ContainerName::Cursor, refill.uid.get()),
                        destination: slot(ContainerName::BeaconPayment, 0),
                    },
                ],
                filter_strings: Vec::new(),
                filter_cause: 0,
            }],
        },
    );

    let committed_payment = beacon.get_stack(0);
    assert!(committed_payment.are_equal(&refill));
    let mut payment_updates = Vec::new();
    while let Ok(packet) = packets.try_recv() {
        if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
            && i32::from(id) == CInventorySlot::PACKET_ID
        {
            let mut payload = payload.as_ref();
            let _window = VarUInt::read(&mut payload)?;
            let _slot = VarUInt::read(&mut payload)?;
            if Option::<FullContainerName>::read(&mut payload)?
                .is_some_and(|name| name.container_name == ContainerName::BeaconPayment)
            {
                Option::<NetworkItemStackDescriptor>::read(&mut payload)?;
                payment_updates.push(NetworkItemStackDescriptor::read(&mut payload)?.net_id);
            }
        }
    }
    assert_eq!(payment_updates, [Some(committed_payment.uid)]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[expect(
    clippy::too_many_lines,
    reason = "successive trades exercise every response alias and payment exhaustion in one session"
)]
async fn bedrock_merchant_acknowledges_trade_with_payment_remaining() -> TestResult {
    use pumpkin_inventory::{
        inventory::{Inventory, SimpleInventory},
        merchant::merchant_screen_handler::MerchantScreenHandler,
    };
    use pumpkin_protocol::{
        bedrock::{
            network_item::{ContainerName, FullContainerName},
            server::item_stack_request::{
                ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                SItemStackRequest,
            },
        },
        codec::item_stack_seralizer::ItemStackSerializer,
        java::client::play::MerchantOffer,
    };
    use pumpkin_util::text::TextComponent;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "Customer").await?;
    player
        .screen_handler_sync_handler
        .store_player(player.clone());

    let merchant_inventory = Arc::new(SimpleInventory::new(3));
    merchant_inventory.set_stack(0, ItemStack::new(27, &Item::EMERALD));
    let mut merchant = MerchantScreenHandler::new(
        1,
        player.inventory(),
        merchant_inventory.clone(),
        vec![MerchantOffer {
            base_cost_a: ItemStackSerializer::from(ItemStack::new(9, &Item::EMERALD)),
            output: ItemStackSerializer::from(ItemStack::new(1, &Item::BOOKSHELF)),
            cost_b: None,
            reward_exp: true,
            uses: 0,
            max_uses: 12,
            xp: 2,
            special_price: 0,
            price_multiplier: 0.05,
            demand: 0,
        }],
    );
    merchant.update_result_slot();
    let preview = merchant_inventory.get_stack(2);
    assert_eq!(preview.item, &Item::BOOKSHELF);
    assert_eq!(preview.item_count, 1);
    assert!(player.inventory().get_slot(0).is_empty());
    let merchant = Arc::new(Mutex::new(merchant));
    player.open_handled_screen_direct(merchant.clone(), &TextComponent::text("Villager"));
    while packets.try_recv().is_ok() {}

    let slot = |container_name, slot_id, stack_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id,
        stack_id,
    };
    let client = player.client.bedrock().ok_or("Bedrock client")?;
    for (trades, source) in [
        (1, ContainerName::CreatedOutput),
        (2, ContainerName::TradeResultPreview),
        (3, ContainerName::Trade2ResultPreview),
    ] {
        let output = merchant_inventory.get_stack(2);
        assert_eq!(output.item, &Item::BOOKSHELF);
        let request_id = -2 - i32::from(trades);
        let destination = player.inventory().get_slot(0);
        let destination_id = if destination.is_empty() {
            0
        } else {
            destination.uid.get()
        };
        client.handle_item_stack_request(
            &player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: request_id.into(),
                    actions: vec![ItemStackRequestAction::Take {
                        count: 1,
                        source: slot(source, 50, output.uid.get()),
                        destination: slot(ContainerName::HotBar, 0, destination_id),
                    }],
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );

        let payment = merchant_inventory.get_stack(0);
        assert_eq!(payment.item_count, 27 - 9 * trades);
        let placed = player.inventory().get_slot(0);
        assert_eq!(placed.item, &Item::BOOKSHELF);
        assert_eq!(placed.item_count, trades);
        assert_eq!(
            merchant
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .offers[0]
                .uses,
            i32::from(trades)
        );
        let next_preview = merchant_inventory.get_stack(2);
        assert_eq!(next_preview.is_empty(), trades == 3);

        let response = read_single_stack_response(&mut packets, request_id, 0)?;
        let preview_id = (!next_preview.is_empty()).then(|| next_preview.uid.get());
        let preview = (50, 50, next_preview.item_count, preview_id);
        let source_update = match source {
            ContainerName::CreatedOutput => (50, 50, 0, None),
            _ => preview,
        };
        for (alias, expected) in [
            (ContainerName::Trade2ResultPreview, preview),
            (source, source_update),
        ] {
            let updates: Vec<_> = response
                .iter()
                .filter_map(|(container, slot)| (*container == alias).then_some(*slot))
                .collect();
            assert_eq!(updates, [expected], "Trade output for {alias:?}");
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_equippable_use_does_not_publish_the_reentrant_equip_twice() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_data::data_component_impl::EquipmentSlot;
    use std::sync::atomic::AtomicUsize;

    struct EquipSecondHelmet {
        head_slot: usize,
        inner_started: AtomicBool,
        equipment_events: Arc<EquipmentEvents>,
    }

    impl EventRwHandler<PlayerStatisticIncrementEvent> for EquipSecondHelmet {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.inner_started.swap(true, Ordering::Relaxed) {
                    return;
                }

                let inventory = event.player.inventory();
                assert_eq!(inventory.get_slot(self.head_slot).item, &Item::IRON_HELMET);
                assert!(inventory.get_slot(0).is_empty());
                assert_eq!(self.equipment_events.0.load(Ordering::Relaxed), 0);
                inventory.set_slot(0, ItemStack::new(1, &Item::DIAMOND_HELMET));
                if let Some(java) = event.player.client.java() {
                    java.handle_use_item(&event.player, &main_hand_use(2), server);
                }
                assert_eq!(
                    inventory.get_slot(self.head_slot).item,
                    &Item::DIAMOND_HELMET
                );
                assert_eq!(inventory.get_slot(0).item, &Item::IRON_HELMET);
                assert_eq!(self.equipment_events.0.load(Ordering::Relaxed), 1);
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player
        .get_entity()
        .first_tick
        .store(false, Ordering::Relaxed);
    let inventory = player.inventory();
    let head_slot = inventory
        .equipment_slot_index(&EquipmentSlot::HEAD)
        .ok_or("Player head slot")?;
    inventory.set_selected_slot(0);
    assert!(inventory.get_slot(head_slot).is_empty());
    inventory.set_slot(0, ItemStack::new(1, &Item::IRON_HELMET));

    let equipment_events = Arc::new(EquipmentEvents(AtomicUsize::new(0)));
    let listener = Arc::new(EquipSecondHelmet {
        head_slot,
        inner_started: AtomicBool::new(false),
        equipment_events: equipment_events.clone(),
    });
    server
        .plugin_manager
        .register_blocking::<GenericGameEvent, _>(
            equipment_events.clone(),
            EventPriority::Normal,
            None,
        );
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );

    player
        .client
        .java()
        .ok_or("Java client")?
        .handle_use_item(&player, &main_hand_use(1), &server);
    assert!(listener.inner_started.load(Ordering::Relaxed));
    assert_eq!(inventory.get_slot(head_slot).item, &Item::DIAMOND_HELMET);
    assert_eq!(inventory.get_slot(0).item, &Item::IRON_HELMET);
    assert_eq!(
        equipment_events.0.load(Ordering::Relaxed),
        1,
        "the outer use must not publish the callback's equip event again"
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_break_observer_preserves_the_replacement_without_animating_it() -> TestResult {
    use pumpkin_data::{data_component_impl::EquipmentSlot, statistic::StatisticCategory};
    use pumpkin_protocol::{
        codec::item_stack_seralizer::ItemStackSerializer,
        java::{
            client::play::{CEntityStatus, CKeepAlive, CSetPlayerInventory},
            packet_decoder::TCPNetworkDecoder,
        },
    };

    struct RefillBrokenSlot(AtomicBool);
    impl EventRwHandler<PlayerItemBreakEvent> for RefillBrokenSlot {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerItemBreakEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.load(Ordering::Relaxed) {
                    assert!(event.player.inventory().get_slot(0).is_empty());
                    event
                        .player
                        .inventory()
                        .set_slot(0, ItemStack::new(1, &Item::STICK));
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, peer) = java_equipment_watcher(&server, &world)?;
    let actor: Arc<dyn EntityBase> = player.clone();
    world.entity_tracker.add_entity(&actor, &world);
    let listener = Arc::new(RefillBrokenSlot(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PlayerItemBreakEvent, _>(
            listener.clone(),
            EventPriority::Normal,
            None,
        );
    let client = player.client.java().ok_or("Java client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let rod = &Item::WARPED_FUNGUS_ON_A_STICK;
    let status = crate::entity::equipment_break_status(&EquipmentSlot::MAIN_HAND) as u8;
    for (replace, stat) in [(false, 1), (true, 2)] {
        listener.0.store(replace, Ordering::Relaxed);
        let mut stack = ItemStack::new(1, rod);
        stack.set_damage(stack.get_max_damage().ok_or("Rod durability")? - 1);
        player.inventory().set_slot(0, stack);
        assert!(player.damage_item_in_slot(&EquipmentSlot::MAIN_HAND, 1));
        assert_eq!(player.inventory().get_selected_slot(), 0);
        let expected = if replace { &Item::STICK } else { &Item::AIR };
        assert_eq!(player.inventory().get_slot(0).item, expected);
        assert_eq!(
            player.get_stat(StatisticCategory::Broken, i32::from(rod.id)),
            stat
        );
        assert!(client.try_send_packet(&CKeepAlive::new(73)));
        let (animations, updates) =
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut animations = Vec::new();
                let mut updates = Vec::new();
                loop {
                    let packet = decoder.get_raw_packet().await?;
                    let mut payload = packet.payload.as_ref();
                    if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
                        return Ok::<_, Box<dyn std::error::Error>>((animations, updates));
                    }
                    if packet.id == CEntityStatus::to_id(CURRENT_MC_VERSION)
                        && payload.get_i32_be()? == player.entity_id()
                        && payload.get_u8()? == status
                    {
                        animations.push(status);
                    }
                    if packet.id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION)
                        && payload.get_var_int()?.0 == 0
                    {
                        let stack = ItemStackSerializer::read_with_version(
                            &mut payload,
                            &CURRENT_MC_VERSION,
                        )?;
                        updates.push(stack.0.item);
                    }
                }
            })
            .await??;
        assert_eq!(animations.len(), usize::from(!replace));
        assert_eq!(updates, [expected]);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_air_use_preserves_the_interaction_listeners_successor() -> TestResult {
    use crate::plugin::api::events::player::player_interact_event::PlayerInteractEvent;

    struct StartShield(ReplacePlayerItemUse);
    impl EventRwHandler<PlayerInteractEvent> for StartShield {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            _: &'a mut PlayerInteractEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.calls.fetch_add(1, Ordering::Relaxed);
                self.0.start_successor();
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player.hunger_manager.level.store(10);
    let apple = ItemStack::new(1, &Item::APPLE);
    player.inventory().set_held_item(apple.clone());
    let observer = Arc::new(StartShield(ReplacePlayerItemUse {
        player: player.clone(),
        trigger: GameEvent::ItemInteractStart,
        calls: std::sync::atomic::AtomicU32::new(0),
        replace: true,
    }));
    server
        .plugin_manager
        .register_blocking::<PlayerInteractEvent, _>(observer.clone(), EventPriority::Normal, None);
    player
        .client
        .java()
        .ok_or("Java client")?
        .handle_use_item(&player, &main_hand_use(1), &server);
    assert_eq!(observer.0.calls.load(Ordering::Relaxed), 1);
    observer.0.assert_successor();
    assert_eq!(player.inventory().held_item().uid, apple.uid);
    assert_eq!(player.get_food_level(), 10);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_air_use_rechecks_spectator_after_the_statistic_listener() -> TestResult {
    use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;
    use pumpkin_util::{GameMode, Hand};

    struct ChangeMode(AtomicBool);
    impl EventRwHandler<PlayerStatisticIncrementEvent> for ChangeMode {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PlayerStatisticIncrementEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if self.0.load(Ordering::Relaxed) {
                    event.player.set_gamemode(GameMode::Spectator);
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_equipment_watcher(&server, &world)?;
    player.hunger_manager.level.store(10);
    let apple = ItemStack::new(1, &Item::APPLE);
    player.inventory().set_held_item(apple.clone());
    let observer = Arc::new(ChangeMode(AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<PlayerStatisticIncrementEvent, _>(
            observer.clone(),
            EventPriority::Normal,
            None,
        );
    let client = player.client.java().ok_or("Java client")?;
    for (sequence, change_mode, mode, hand) in [
        (1, true, GameMode::Spectator, None),
        (2, false, GameMode::Survival, Some(Hand::Right)),
    ] {
        observer.0.store(change_mode, Ordering::Relaxed);
        player.set_gamemode(GameMode::Survival);
        client.handle_use_item(&player, &main_hand_use(sequence), &server);
        assert_eq!(player.gamemode.load(), mode);
        assert_eq!(
            *player
                .living_entity
                .active_hand
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            hand
        );
        assert_eq!(player.inventory().held_item().uid, apple.uid);
        assert_eq!(player.get_food_level(), 10);
    }
    world.level.shutdown().await;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RiptideCallback {
    Riptide,
    Statistic,
    Damage,
    Inventory,
    CancelDamage,
    None,
}

struct StartUseDuringRiptide {
    callback: RiptideCallback,
    successor: ReplacePlayerItemUse,
    initial_velocity: Vector3<f64>,
    statistic_seen: AtomicBool,
}

impl StartUseDuringRiptide {
    fn on_callback(&self, callback: RiptideCallback) {
        if self.callback == callback {
            self.successor.calls.fetch_add(1, Ordering::Relaxed);
            self.successor.start_successor();
        }
    }
}

impl EventRwHandler<crate::plugin::api::events::player::player_riptide::PlayerRiptideEvent>
    for StartUseDuringRiptide
{
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut crate::plugin::api::events::player::player_riptide::PlayerRiptideEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move { self.on_callback(RiptideCallback::Riptide) })
    }
}

impl EventRwHandler<PlayerItemDamageEvent> for StartUseDuringRiptide {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerItemDamageEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.callback == RiptideCallback::CancelDamage {
                event.cancelled = true;
            }
            self.on_callback(RiptideCallback::Damage);
        })
    }
}

use crate::plugin::api::events::player::player_statistic_increment::PlayerStatisticIncrementEvent;

impl EventRwHandler<PlayerStatisticIncrementEvent> for StartUseDuringRiptide {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PlayerStatisticIncrementEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.player.gameprofile.id == self.successor.player.gameprofile.id
                && event.statistic_id == format!("Used:{}", Item::TRIDENT.id)
            {
                assert_eq!(event.player.inventory().held_item().get_damage(), 0);
                assert_eq!(
                    event.player.get_entity().velocity.load(),
                    self.initial_velocity
                );
                assert!(!event.player.living_entity.is_auto_spin_attack());
                self.statistic_seen.store(true, Ordering::Relaxed);
                self.on_callback(RiptideCallback::Statistic);
            }
        })
    }
}

impl EventRwHandler<PacketSentEvent> for StartUseDuringRiptide {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            use pumpkin_protocol::java::client::play::CSetPlayerInventory;
            if self.callback == RiptideCallback::Inventory
                && event.player.gameprofile.id == self.successor.player.gameprofile.id
                && event.packet_id == CSetPlayerInventory::to_id(CURRENT_MC_VERSION)
                && event.payload.as_ref().get_var_int().is_ok_and(|slot| {
                    slot.0 == i32::from(event.player.inventory().get_selected_slot())
                })
            {
                assert_eq!(event.player.inventory().held_item().get_damage(), 1);
                assert_ne!(
                    event.player.get_entity().velocity.load(),
                    self.initial_velocity
                );
                assert!(event.player.living_entity.is_auto_spin_attack());
                self.on_callback(RiptideCallback::Inventory);
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_riptide_release_obeys_use_ownership_through_callbacks() -> TestResult {
    use crate::plugin::api::events::player::player_riptide::PlayerRiptideEvent;
    use pumpkin_data::{data_component_impl::EnchantmentsImpl, enchantment::Enchantment};
    use pumpkin_util::Hand;

    for callback in [
        RiptideCallback::Riptide,
        RiptideCallback::Statistic,
        RiptideCallback::Damage,
        RiptideCallback::Inventory,
        RiptideCallback::CancelDamage,
        RiptideCallback::None,
    ] {
        let folder = tempfile::tempdir()?;
        let (server, world) = inventory_world(&folder).await?;
        let (player, _peer) = java_equipment_watcher(&server, &world)?;
        // Supply wetness directly to exercise release and application of Riptide.
        player
            .get_entity()
            .touching_water
            .store(true, Ordering::Relaxed);
        let mut trident = ItemStack::new(1, &Item::TRIDENT);
        trident.set_data_component(EnchantmentsImpl {
            enchantment: vec![(&Enchantment::RIPTIDE, 1)].into(),
        });
        player.inventory().set_held_item(trident.clone());
        player
            .living_entity
            .set_active_hand(Hand::Right, trident.clone(), 71_980);
        let velocity = player.get_entity().velocity.load();
        assert!(!player.living_entity.is_auto_spin_attack());
        let observer = Arc::new(StartUseDuringRiptide {
            callback,
            initial_velocity: velocity,
            statistic_seen: AtomicBool::new(false),
            successor: ReplacePlayerItemUse {
                player: player.clone(),
                trigger: GameEvent::ItemInteractFinish,
                calls: AtomicU32::new(0),
                replace: true,
            },
        });
        server
            .plugin_manager
            .register_blocking::<PlayerRiptideEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<PlayerItemDamageEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<PlayerStatisticIncrementEvent, _>(
                observer.clone(),
                EventPriority::Normal,
                None,
            );
        server
            .plugin_manager
            .register_blocking::<PacketSentEvent, _>(observer.clone(), EventPriority::Normal, None);
        let launched = matches!(
            callback,
            RiptideCallback::Inventory | RiptideCallback::CancelDamage | RiptideCallback::None
        );
        let successor = !matches!(
            callback,
            RiptideCallback::CancelDamage | RiptideCallback::None
        );
        send_java_item_release(&player, &server)?;
        java_writer_fence(player.client.java().ok_or("Java player")?).await?;
        assert_eq!(
            observer.statistic_seen.load(Ordering::Relaxed),
            callback != RiptideCallback::Riptide
        );
        assert_eq!(
            observer.successor.calls.load(Ordering::Relaxed),
            u32::from(successor)
        );
        assert_eq!(player.get_entity().velocity.load() != velocity, launched);
        assert_eq!(player.living_entity.is_auto_spin_attack(), launched);
        let stored = player.inventory().held_item();
        assert_eq!(stored.uid, trident.uid);
        assert_eq!(
            stored.get_damage(),
            i32::from(launched && callback != RiptideCallback::CancelDamage)
        );
        if successor {
            observer.successor.assert_successor();
        }
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_personal_crafting_sync_recovers_after_closing_a_chest() -> TestResult {
    use pumpkin_inventory::{
        generic_container_screen_handler::create_generic_9x3, inventory::SimpleInventory,
    };
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_slot::CInventorySlot,
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::inventory_transaction::WINDOW_ID_UI,
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    use pumpkin_util::text::TextComponent;

    fn crafting_input_updates(
        packets: &mut BedrockQueue,
    ) -> Result<Vec<(u32, NetworkItemStackDescriptor)>, Box<dyn std::error::Error>> {
        let mut updates = Vec::new();
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CInventorySlot::PACKET_ID
            {
                let mut payload = payload.as_ref();
                let container = VarUInt::read(&mut payload)?.0;
                let slot = VarUInt::read(&mut payload)?.0;
                let name = Option::<FullContainerName>::read(&mut payload)?;
                if container == WINDOW_ID_UI as u32
                    && name.is_some_and(|name| name.container_name == ContainerName::CraftingInput)
                {
                    Option::<NetworkItemStackDescriptor>::read(&mut payload)?;
                    let stack = NetworkItemStackDescriptor::read(&mut payload)?;
                    assert!(payload.is_empty());
                    updates.push((slot, stack));
                }
            }
        }
        Ok(updates)
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "Crafter").await?;
    attach_personal_screen(&player);
    player.resync_player_inventory_screen();
    assert!(
        crafting_input_updates(&mut packets)?
            .iter()
            .any(|(slot, stack)| *slot == 28 && stack.id == 0)
    );

    let chest = create_generic_9x3(
        1,
        player.inventory(),
        Arc::new(SimpleInventory::new(27)),
        player.as_ref(),
    );
    let chest: pumpkin_inventory::screen_handler::SharedScreenHandler = Arc::new(Mutex::new(chest));
    player.open_handled_screen_direct(chest.clone(), &TextComponent::text("Chest"));
    assert!(player.is_active_screen(&chest));
    while packets.try_recv().is_ok() {}

    let input = ItemStack::new(3, &Item::COBBLESTONE);
    player
        .player_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_slot(1)
        .set_stack(input.clone());
    player.sync_inventory_to_client();
    assert!(crafting_input_updates(&mut packets)?.is_empty());

    player.close_handled_screen();
    assert!(!player.is_active_screen(&chest));
    player.tick(&server);
    let updates: Vec<_> = crafting_input_updates(&mut packets)?
        .into_iter()
        .filter_map(|(slot, stack)| (slot == 28).then_some((stack.net_id, stack.stack_size)))
        .collect();
    assert_eq!(updates, [(Some(input.uid), 3)]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_stonecutter_selection_updates_the_preview_and_recipe_in_order() -> TestResult {
    use pumpkin_inventory::{Inventory, stonecutter_screen_handler::StonecutterScreenHandler};
    use pumpkin_protocol::{
        ServerPacket,
        java::{
            client::play::{CKeepAlive, CSetContainerProperty},
            packet_decoder::TCPNetworkDecoder,
            server::play::SContainerButtonClick,
        },
    };
    use pumpkin_util::text::TextComponent;

    struct SelectAnotherRecipe(AtomicBool);
    impl EventRwHandler<PacketSentEvent> for SelectAnotherRecipe {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.packet_id == CSetContainerProperty::to_id(CURRENT_MC_VERSION)
                    && CSetContainerProperty::read(&mut event.payload.as_ref(), &CURRENT_MC_VERSION)
                        .is_ok_and(|property| {
                            property.window_id.0 == 1
                                && property.property == 0
                                && property.value == 0
                        })
                    && !self.0.swap(true, Ordering::Relaxed)
                {
                    event
                        .player
                        .on_container_button_click(&SContainerButtonClick {
                            window_id: 1.into(),
                            button_id: 1.into(),
                        });
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, peer) = java_player(&server, &world, "StonecutterUser")?;
    let client = player.client.java().ok_or("Java player")?;
    client.player.store(Arc::new(Some(player.clone())));
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    let stonecutter = StonecutterScreenHandler::new(1, player.inventory(), None);
    let input = ItemStack::new(1, &Item::COPPER_BLOCK);
    let recipes = stonecutter.get_available_recipes(&input);
    let first = recipes
        .first()
        .ok_or("First stonecutter recipe")?
        .assemble();
    let second = recipes
        .get(1)
        .ok_or("Second stonecutter recipe")?
        .assemble();
    assert_ne!(first.item, second.item);
    stonecutter.input_inventory.set_stack(0, input);
    let output = stonecutter.output_inventory.clone();
    player.open_handled_screen_direct(
        Arc::new(Mutex::new(stonecutter)),
        &TextComponent::text("Stonecutter"),
    );

    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    assert!(client.try_send_packet(&CKeepAlive::new(73)));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while decoder.get_raw_packet().await?.id != CKeepAlive::to_id(CURRENT_MC_VERSION) {}
        Ok::<(), Box<dyn std::error::Error>>(())
    })
    .await??;

    let listener = Arc::new(SelectAnotherRecipe(AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<PacketSentEvent, _>(listener.clone(), EventPriority::Normal, None);
    player.on_container_button_click(&SContainerButtonClick {
        window_id: 1.into(),
        button_id: 0.into(),
    });
    assert_eq!(output.get_stack(0).item, first.item);
    player.resync_active_inventory_screen();
    java_writer_fence(client).await?;
    assert!(listener.0.load(Ordering::Relaxed));
    assert_eq!(output.get_stack(0).item, second.item);
    player.tick(&server);
    assert!(client.try_send_packet(&CKeepAlive::new(73)));

    assert_stonecutter_updates(
        &mut decoder,
        &[
            (first.item, first.item_count),
            (second.item, second.item_count),
        ],
    )
    .await?;
    world.level.shutdown().await;
    Ok(())
}

async fn assert_stonecutter_updates(
    decoder: &mut pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder<
        tokio::io::BufReader<tokio::io::DuplexStream>,
    >,
    expected_previews: &[(&'static Item, u8)],
) -> TestResult {
    use pumpkin_protocol::{
        ServerPacket,
        codec::item_stack_seralizer::ItemStackSerializer,
        java::client::play::{
            CKeepAlive, CSetContainerContent, CSetContainerProperty, CSetContainerSlot,
        },
    };

    let (recipe_values, preview_items) =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut recipes = Vec::new();
            let mut previews = Vec::new();
            loop {
                let packet = decoder.get_raw_packet().await?;
                let mut payload = packet.payload.as_ref();
                if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) && payload.get_i64_be()? == 73
                {
                    return Ok::<_, Box<dyn std::error::Error>>((recipes, previews));
                }
                if packet.id == CSetContainerProperty::to_id(CURRENT_MC_VERSION) {
                    let property = CSetContainerProperty::read(&mut payload, &CURRENT_MC_VERSION)?;
                    if property.window_id.0 == 1 && property.property == 0 {
                        recipes.push(property.value);
                    }
                }
                let full = packet.id == CSetContainerContent::to_id(CURRENT_MC_VERSION);
                if (full || packet.id == CSetContainerSlot::to_id(CURRENT_MC_VERSION))
                    && payload.get_container_id(&CURRENT_MC_VERSION)?.0 == 1
                {
                    let _revision = payload.get_var_int()?;
                    // A forced resync sends the full screen. The next tick sends
                    // the updated result slot alone after the selection changes.
                    if full {
                        assert!(payload.get_var_int()?.0 >= 2);
                        ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                    } else if payload.get_i16_be()? != 1 {
                        continue;
                    }
                    let preview =
                        ItemStackSerializer::read_with_version(&mut payload, &CURRENT_MC_VERSION)?;
                    previews.push((preview.0.item, preview.0.item_count));
                }
            }
        })
        .await??;
    assert_eq!(recipe_values, [0, 1]);
    assert_eq!(preview_items, expected_previews);
    Ok(())
}

fn open_boat_cargo(
    world: &Arc<World>,
    player: &Arc<Player>,
) -> TestResult<Arc<crate::entity::vehicle::boat::BoatEntity>> {
    use crate::entity::vehicle::boat::BoatEntity;

    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    player.get_entity().set_pos(CENTER);
    player.get_entity().set_sneaking(true);
    let boat = Arc::new(BoatEntity::new(Entity::new(
        world.clone(),
        CENTER,
        &EntityType::OAK_CHEST_BOAT,
    )));
    assert!(world.spawn_entity(boat.clone()));
    boat.get_container_inventory()
        .ok_or("missing chest")?
        .set_stack(0, ItemStack::new(2, &Item::DIAMOND));
    assert!(boat.interact(player, &mut ItemStack::EMPTY.clone()));
    assert_ne!(
        player
            .screen_owner()
            .handler
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sync_id(),
        0
    );
    Ok(boat)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_delayed_boat_click_cannot_take_cargo_before_the_next_tick() -> TestResult {
    use pumpkin_protocol::java::server::play::SlotActionType;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, _peer) = java_player(&server, &world, "BoatClick")?;
    let boat = open_boat_cargo(&world, &player)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = player.screen_owner().handler;
    let (sync_id, cursor) = {
        let handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        (
            handler.sync_id(),
            handler.get_behaviour().cursor_stack.clone(),
        )
    };
    let mut click = player_inventory_click(0, SlotActionType::Pickup);
    click.sync_id = i32::from(sync_id).into();
    boat.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
    player.on_slot_click(click, &server);
    assert_eq!(cargo.get_stack(0).item_count, 2);
    assert!(
        cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
    );
    assert!(player.is_active_screen(&screen));
    player.tick(&server);
    assert!(!player.is_active_screen(&screen));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_cargo_rejects_spectator_and_out_of_range_requests() -> TestResult {
    use pumpkin_protocol::{
        Packet,
        bedrock::{
            client::inventory_content::CInventoryContent,
            network_item::{ContainerName, FullContainerName, NetworkItemStackDescriptor},
            server::{
                item_stack_request::{
                    ItemStackRequest, ItemStackRequestAction, ItemStackRequestSlotInfo,
                    SItemStackRequest,
                },
                player_auth_input::InputData,
            },
        },
        codec::var_uint::VarUInt,
        serial::PacketRead,
    };
    use pumpkin_util::GameMode;

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "BoatClick").await?;
    let client = player.client.bedrock().ok_or("missing client")?;
    let boat = open_boat_cargo(&world, &player)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = player.screen_owner().handler;
    let (sync_id, cursor) = {
        let handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        (
            handler.sync_id(),
            handler.get_behaviour().cursor_stack.clone(),
        )
    };
    let slot = |container_name, stack_id| ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name,
            dynamic_id: None,
        },
        slot_id: 0,
        stack_id,
    };
    assert!(player.set_gamemode(GameMode::Spectator));
    for (id, embedded) in [(-27, false), (-29, true), (-31, false)] {
        if id == -31 {
            assert!(player.set_gamemode(GameMode::Survival));
            boat.get_entity().set_pos(CENTER.add_raw(12.0, 0.0, 0.0));
        }
        assert!(player.is_active_screen(&screen));
        while packets.try_recv().is_ok() {}
        let request = ItemStackRequest {
            request_id: id.into(),
            actions: vec![ItemStackRequestAction::Take {
                count: 1,
                source: slot(ContainerName::LevelEntity, cargo.get_stack(0).uid.get()),
                destination: slot(ContainerName::Cursor, 0),
            }],
            filter_strings: Vec::new(),
            filter_cause: 0,
        };
        if embedded {
            let mut input = super::vehicle_tests::bedrock_input_at(CENTER.to_f32_lossy());
            input
                .input_data
                .set(InputData::PerformItemStackRequest as usize, true);
            input.item_stack_request = Some(request);
            client.handle_player_auth_input(&player, input, &server);
        } else {
            client.handle_item_stack_request(
                &player,
                SItemStackRequest {
                    requests: vec![request],
                },
            );
        }
        assert_eq!(cargo.get_stack(0).item_count, 2);
        assert!(
            cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
        assert!(read_single_stack_response(&mut packets, id, 1)?.is_empty());
        let mut refreshed = false;
        while let Ok(packet) = packets.try_recv() {
            if let Some((id, payload)) = crate::net::bedrock::split_raw_packet(&packet.data)
                && i32::from(id) == CInventoryContent::PACKET_ID
            {
                let mut data = payload.as_ref();
                if VarUInt::read(&mut data)?.0 == u32::from(sync_id) {
                    assert_eq!(VarUInt::read(&mut data)?.0, 27);
                    assert_eq!(NetworkItemStackDescriptor::read(&mut data)?.stack_size, 2);
                    refreshed = true;
                }
            }
        }
        assert!(refreshed);
    }
    player.tick(&server);
    assert!(!player.is_active_screen(&screen));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shared_boat_transfers_conserve_cargo_across_two_viewers() -> TestResult {
    use pumpkin_inventory::Inventory;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (a, _wire_a) = java_player(&server, &world, "BoatA")?;
    let (b, _wire_b) = java_player(&server, &world, "BoatB")?;
    let boat = open_boat_cargo(&world, &a)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    b.get_entity().set_pos(CENTER);
    b.get_entity().set_sneaking(true);
    b.screen_handler_sync_handler.store_player(b.clone());
    assert!(boat.interact(&b, &mut ItemStack::EMPTY.clone()));
    let screen = a.screen_owner().handler;
    let remaining = {
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let last = handler.get_behaviour().slots.len() - 1;
        let destination = handler.get_behaviour().slots[last].clone();
        let other = b.clone();
        handler.get_behaviour_mut().slots[last] = Arc::new(ChangeAfterInsertCheck(
            destination,
            Box::new(move || {
                let second = other.screen_owner().handler;
                let mut menu = second.lock().unwrap_or_else(PoisonError::into_inner);
                menu.quick_move(other.as_ref(), 0);
            }),
        ));
        handler.quick_move(a.as_ref(), 0);
        cargo.get_stack(0)
    };
    assert!(remaining.is_empty());
    assert_eq!(b.inventory().count(&Item::DIAMOND), 2);
    assert_eq!(a.inventory().count(&Item::DIAMOND), 0);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mount_hotbar_swap_refused_after_health_reaches_zero() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    use pumpkin_inventory::Inventory;
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "Swap")?;
    viewer.get_entity().set_pos(CENTER);
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    assert!(world.spawn_entity(horse.clone()));
    horse.open_custom_inventory_screen(&viewer);
    let screen = viewer.screen_owner().handler;
    let equipped = {
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(handler.can_use(viewer.as_ref()));
        viewer
            .inventory()
            .set_stack(0, ItemStack::new(1, &Item::SADDLE));
        let slot = handler.get_behaviour().slots[0].clone();
        handler.get_behaviour_mut().slots[0] = Arc::new(ChangeAfterInsertCheck(
            slot,
            Box::new(move || {
                horse.mob_entity.living_entity.set_health(0.0);
            }),
        ));
        handler.on_slot_click(0, 0, SlotActionType::Swap, viewer.as_ref());
        handler.get_behaviour().slots[0].get_stack()
    };
    assert_eq!(viewer.inventory().get_stack(0).item, &Item::SADDLE);
    assert!(equipped.is_empty());
    world.level.shutdown().await;
    Ok(())
}

fn cargo_request_slot(
    name: pumpkin_protocol::bedrock::network_item::ContainerName,
    stack: &ItemStack,
) -> pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestSlotInfo {
    use pumpkin_protocol::bedrock::{
        network_item::FullContainerName, server::item_stack_request::ItemStackRequestSlotInfo,
    };
    ItemStackRequestSlotInfo {
        container_name: FullContainerName {
            container_name: name,
            dynamic_id: None,
        },
        slot_id: 0,
        stack_id: if stack.is_empty() { 0 } else { stack.uid.get() },
    }
}

fn send_cargo_action(
    player: &Arc<Player>,
    packets: &mut BedrockQueue,
    request_id: i32,
    action: pumpkin_protocol::bedrock::server::item_stack_request::ItemStackRequestAction,
    expected_result: u8,
) -> TestResult {
    use pumpkin_protocol::bedrock::server::item_stack_request::{
        ItemStackRequest, SItemStackRequest,
    };
    player
        .client
        .bedrock()
        .ok_or("missing client")?
        .handle_item_stack_request(
            player,
            SItemStackRequest {
                requests: vec![ItemStackRequest {
                    request_id: request_id.into(),
                    actions: vec![action],
                    filter_strings: Vec::new(),
                    filter_cause: 0,
                }],
            },
        );
    read_single_stack_response(packets, request_id, expected_result)?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_boat_place_respects_capacity_and_keeps_both_stacks() -> TestResult {
    use pumpkin_protocol::bedrock::{
        network_item::ContainerName, server::item_stack_request::ItemStackRequestAction as Action,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "BoatPlace").await?;
    let boat = open_boat_cargo(&world, &player)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let inventory = player.inventory();
    inventory.set_slot(0, ItemStack::new(63, &Item::DIAMOND));
    let take = |count| Action::Take {
        count,
        source: cargo_request_slot(ContainerName::LevelEntity, &cargo.get_stack(0)),
        destination: cargo_request_slot(ContainerName::HotBar, &inventory.get_slot(0)),
    };
    send_cargo_action(&player, &mut packets, -7, take(2), 1)?;
    assert_eq!(cargo.get_stack(0).item_count, 2);
    assert_eq!(inventory.get_slot(0).item_count, 63);
    send_cargo_action(&player, &mut packets, -9, take(1), 0)?;
    assert_eq!(cargo.get_stack(0).item_count, 1);
    assert_eq!(inventory.get_slot(0).item_count, 64);
    send_cargo_action(
        &player,
        &mut packets,
        -11,
        Action::Place {
            count: 1,
            source: cargo_request_slot(ContainerName::HotBar, &inventory.get_slot(0)),
            destination: cargo_request_slot(ContainerName::LevelEntity, &cargo.get_stack(0)),
        },
        0,
    )?;
    assert_eq!(cargo.get_stack(0).item_count, 2);
    assert_eq!(inventory.get_slot(0).item_count, 63);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_mount_swap_checks_equipment_before_spending_the_hotbar() -> TestResult {
    use crate::entity::passive::{abstract_horse::AbstractHorse, horse::HorseEntity};
    use pumpkin_protocol::bedrock::{
        network_item::ContainerName, server::item_stack_request::ItemStackRequestAction as Action,
    };

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (player, mut packets) = bedrock_player(&server, &world, "HorseSwap").await?;
    let horse = HorseEntity::new(Entity::new(world.clone(), CENTER, &EntityType::HORSE));
    horse.set_tamed(true);
    assert!(world.spawn_entity(horse.clone()));
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    horse.open_custom_inventory_screen(&player);
    let saddle = player
        .screen_owner()
        .handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_behaviour()
        .slots[0]
        .clone();
    assert!(saddle.get_stack().is_empty());
    let inventory = player.inventory();
    let swap = || Action::Swap {
        slot1: cargo_request_slot(ContainerName::HotBar, &inventory.get_slot(0)),
        slot2: cargo_request_slot(ContainerName::HorseEquip, &saddle.get_stack()),
    };
    inventory.set_slot(0, ItemStack::new(1, &Item::DIAMOND));
    send_cargo_action(&player, &mut packets, -7, swap(), 1)?;
    assert!(saddle.get_stack().is_empty());
    assert_eq!(inventory.get_slot(0).item, &Item::DIAMOND);
    inventory.set_slot(0, ItemStack::new(1, &Item::SADDLE));
    send_cargo_action(&player, &mut packets, -9, swap(), 0)?;
    assert_eq!(saddle.get_stack().item, &Item::SADDLE);
    assert!(inventory.get_slot(0).is_empty());
    world.level.shutdown().await;
    Ok(())
}

// Force a writer to run after eligibility but before the actual slot write.
struct ChangeAfterInsertCheck(
    Arc<dyn pumpkin_inventory::slot::Slot>,
    Box<dyn Fn() + Send + Sync>,
);

impl pumpkin_inventory::slot::Slot for ChangeAfterInsertCheck {
    fn get_inventory(&self) -> Arc<dyn pumpkin_inventory::Inventory> {
        self.0.get_inventory()
    }
    fn get_index(&self) -> usize {
        self.0.get_index()
    }
    fn set_id(&self, id: usize) {
        self.0.set_id(id);
    }
    fn mark_dirty(&self) {
        self.0.mark_dirty();
    }
    fn can_insert(&self, stack: &ItemStack) -> bool {
        let eligible = self.0.can_insert(stack);
        (self.1)();
        eligible
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_cursor_and_drag_preserve_a_competing_deposit() -> TestResult {
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatDrag")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    let cursor = {
        let mut handler = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = handler.get_behaviour().slots[0].clone();
        let other = slot.clone();
        handler.get_behaviour_mut().slots[0] = Arc::new(ChangeAfterInsertCheck(
            slot,
            Box::new(move || {
                other.set_stack(ItemStack::new(1, &Item::EMERALD));
            }),
        ));
        let cursor = handler.get_behaviour().cursor_stack.clone();
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) =
            ItemStack::new(2, &Item::GOLD_INGOT);
        handler.on_slot_click(0, 0, SlotActionType::Pickup, viewer.as_ref());
        assert_eq!(cargo.get_stack(0).item, &Item::EMERALD);
        assert_eq!(
            cursor.lock().unwrap_or_else(PoisonError::into_inner).item,
            &Item::GOLD_INGOT
        );
        cargo.set_stack(0, ItemStack::EMPTY.clone());
        handler.get_behaviour_mut().drag_slots = vec![0, 1];
        handler.on_slot_click(-999, 2, SlotActionType::QuickCraft, viewer.as_ref());
        cursor
    };
    assert_eq!(cargo.get_stack(0).item, &Item::EMERALD);
    assert_eq!(cargo.get_stack(1).item_count, 1);
    assert_eq!(
        cursor
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .item_count,
        1
    );
    world.level.shutdown().await;
    Ok(())
}

// Simulate another viewer replacing cargo after the menu reads its snapshot.
struct ReplaceReadCargo {
    slot: Arc<dyn pumpkin_inventory::slot::Slot>,
    replacement: Mutex<Option<ItemStack>>,
}

impl pumpkin_inventory::slot::Slot for ReplaceReadCargo {
    fn get_inventory(&self) -> Arc<dyn pumpkin_inventory::Inventory> {
        self.slot.get_inventory()
    }
    fn get_index(&self) -> usize {
        self.slot.get_index()
    }
    fn set_id(&self, id: usize) {
        self.slot.set_id(id);
    }
    fn mark_dirty(&self) {
        self.slot.mark_dirty();
    }
    fn get_stack(&self) -> ItemStack {
        let stack = self.slot.get_stack();
        if let Some(other) = self
            .replacement
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            self.slot.set_stack(other);
        }
        stack
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_pickup_cannot_spend_a_replaced_stack() -> TestResult {
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatClick")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    for (before, carried, replacement) in [
        (2, 10, ItemStack::EMPTY.clone()),
        (0, 10, ItemStack::new(1, &Item::DIAMOND)),
        (2, 0, ItemStack::new(1, &Item::GOLD_INGOT)),
    ] {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = menu.get_behaviour().slots[0].clone();
        let cursor = menu.get_behaviour().cursor_stack.clone();
        let stack = |count| {
            if count == 0 {
                ItemStack::EMPTY.clone()
            } else {
                ItemStack::new(count, &Item::DIAMOND)
            }
        };
        cargo.set_stack(0, stack(before));
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) = stack(carried);
        menu.get_behaviour_mut().slots[0] = Arc::new(ReplaceReadCargo {
            slot: slot.clone(),
            replacement: Mutex::new(Some(replacement.clone())),
        });
        menu.on_slot_click(0, 0, SlotActionType::Pickup, viewer.as_ref());
        menu.get_behaviour_mut().slots[0] = slot;
        assert!(cargo.get_stack(0).are_equal(&replacement));
        assert!(
            cursor
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .are_equal(&stack(carried))
        );
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn boat_bundle_selection_and_extraction_follow_the_original_bundle() -> TestResult {
    use pumpkin_data::data_component_impl::BundleContentsImpl;
    use pumpkin_protocol::java::server::play::SlotActionType;
    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let (viewer, _wire) = java_player(&server, &world, "BoatBundle")?;
    let boat = open_boat_cargo(&world, &viewer)?;
    let cargo = boat.get_container_inventory().ok_or("missing chest")?;
    let screen = viewer.screen_owner().handler;
    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    let mut contents = BundleContentsImpl::EMPTY;
    assert!(contents.try_insert(&mut ItemStack::new(2, &Item::DIAMOND)));
    assert!(contents.try_insert(&mut ItemStack::new(1, &Item::EMERALD)));
    bundle.set_data_component(contents);
    let selected = |stack: &ItemStack| {
        stack
            .get_data_component::<BundleContentsImpl>()
            .map(|contents| contents.selected_item)
    };
    for select in [true, false] {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let slot = menu.get_behaviour().slots[0].clone();
        cargo.set_stack(0, bundle.clone());
        let replacement = bundle.copy_with_count(1);
        menu.get_behaviour_mut().slots[0] = Arc::new(ReplaceReadCargo {
            slot: slot.clone(),
            replacement: Mutex::new(Some(replacement.clone())),
        });
        if select {
            menu.set_selected_bundle_item_index(0, 1);
        } else {
            menu.on_slot_click(0, 1, SlotActionType::Pickup, viewer.as_ref());
        }
        menu.get_behaviour_mut().slots[0] = slot;
        assert_eq!(cargo.get_stack(0).uid, replacement.uid);
        assert!(cargo.get_stack(0).are_equal(&replacement));
        assert_eq!(
            selected(&cargo.get_stack(0)),
            Some(BundleContentsImpl::NO_SELECTED_ITEM_INDEX)
        );
        assert!(
            menu.get_behaviour()
                .cursor_stack
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }
    let extracted = {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        menu.set_selected_bundle_item_index(0, 1);
        assert_eq!(selected(&cargo.get_stack(0)), Some(1));
        menu.on_slot_click(0, 1, SlotActionType::Pickup, viewer.as_ref());
        menu.get_behaviour().cursor_stack.clone()
    };
    let extracted = extracted
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(extracted.item_count, 2);
    assert_eq!(extracted.item, &Item::DIAMOND);
    assert_eq!(
        selected(&cargo.get_stack(0)),
        Some(BundleContentsImpl::NO_SELECTED_ITEM_INDEX)
    );
    // The left-click override clears selection before the ordinary pickup.
    let picked_up = {
        let mut menu = screen.lock().unwrap_or_else(PoisonError::into_inner);
        let cursor = menu.get_behaviour().cursor_stack.clone();
        *cursor.lock().unwrap_or_else(PoisonError::into_inner) = ItemStack::EMPTY.clone();
        menu.set_selected_bundle_item_index(0, 0);
        assert_eq!(selected(&cargo.get_stack(0)), Some(0));
        menu.on_slot_click(0, 0, SlotActionType::Pickup, viewer.as_ref());
        cursor
    };
    assert!(cargo.get_stack(0).is_empty());
    assert_eq!(
        selected(&picked_up.lock().unwrap_or_else(PoisonError::into_inner)),
        Some(BundleContentsImpl::NO_SELECTED_ITEM_INDEX)
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hopper_cart_destruction_releases_source_before_cargo_callbacks() -> TestResult {
    use crate::entity::{
        RemovalReason,
        item::ItemEntity,
        vehicle::minecart::{AbstractMinecart, MinecartType},
    };
    use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
    use pumpkin_inventory::Inventory;

    struct InspectSource(Arc<ItemEntity>, AtomicBool);
    impl EventRwHandler<EntitySpawnEvent> for InspectSource {
        fn handle<'a>(
            &'a self,
            _: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                if event.entity_type == EntityType::ITEM.id.to_string() {
                    self.1.store(
                        self.0
                            .get_item_stack()
                            .try_lock()
                            .is_ok_and(|stack| stack.is_empty()),
                        Ordering::Relaxed,
                    );
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let (server, world) = inventory_world(&folder).await?;
    let cart = AbstractMinecart::new(world.clone(), CENTER, MinecartType::Hopper);
    let inventory = cart.container().ok_or("missing hopper")?.clone();
    let source = Arc::new(ItemEntity::new(
        Entity::new(world.clone(), CENTER, &EntityType::ITEM),
        ItemStack::new(3, &Item::DIAMOND),
    ));
    assert!(world.spawn_entity(source.clone()));
    let area = cart.get_entity().bounding_box.load().expand(2.0, 2.0, 2.0);
    let observer = Arc::new(InspectSource(source.clone(), AtomicBool::new(false)));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(observer.clone(), EventPriority::Normal, None);
    // ItemEntity holds the source mutex until the insertion returns.
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (resume, wait) = std::sync::mpsc::channel();
    let pickup = tokio::task::spawn_blocking(move || {
        let Some(transfer) = inventory.begin_transfer() else {
            return false;
        };
        transfer.claim(&cart.get_entity().world.load(), CENTER);
        source.insert_into(|stack| {
            assert!(inventory.update_stack(0, &mut |slot| {
                inventory.drop_on_removal(cart.get_entity(), RemovalReason::Killed);
                *slot = stack.clone();
                true
            }));
            let _ = entered.send(());
            assert!(
                wait.recv_timeout(std::time::Duration::from_secs(30))
                    .is_ok()
            );
            ItemStack::EMPTY.clone()
        })
    });
    paused.await?;
    let save = world.save().await;
    resume.send(())?;
    assert!(pickup.await?);
    assert!(save.is_err());

    world.flush_vehicle_drops();
    assert!(observer.1.load(Ordering::Relaxed));
    let items = world.get_entities_of_type_at_box(&area, |kind| kind == &EntityType::ITEM);
    assert_eq!(items.len(), 1);
    let drop = items[0]
        .cast_any()
        .downcast_ref::<ItemEntity>()
        .ok_or("missing cargo")?
        .get_item_stack()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(drop.item, &Item::DIAMOND);
    assert_eq!(drop.item_count, 3);
    world.level.shutdown().await;
    Ok(())
}
