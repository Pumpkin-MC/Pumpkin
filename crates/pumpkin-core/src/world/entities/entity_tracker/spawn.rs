use super::{
    Arc, Bytes, CHeadRot, CSetEntityMetadata, CSetEquipment, CURRENT_MC_VERSION,
    ItemStackSerializer, JavaClient, Ordering, Player, TrackedEntity, TrackingViewer,
};
use bytes::BufMut;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_protocol::java::client::play::{CSpawnEntity, Metadata};
use pumpkin_util::math::vector3::Vector3;

#[derive(Default)]
pub(super) struct PlayerSpawnPackets {
    spawn: Option<(CSpawnEntity, Bytes)>,
    appearance: Option<PlayerAppearance>,
}

struct PlayerAppearance {
    parts: u8,
    head_yaw: u8,
    skin: Bytes,
    head: Bytes,
}

fn same_spawn(a: &CSpawnEntity, b: &CSpawnEntity) -> bool {
    // The packet distinguishes positive and negative zero.
    let bits = |v: Vector3<f64>| [v.x.to_bits(), v.y.to_bits(), v.z.to_bits()];
    a.entity_id == b.entity_id
        && a.entity_uuid == b.entity_uuid
        && a.r#type == b.r#type
        && bits(a.position) == bits(b.position)
        && bits(a.velocity.0) == bits(b.velocity.0)
        && a.pitch == b.pitch
        && a.yaw == b.yaw
        && a.head_yaw == b.head_yaw
        && a.data == b.data
}

pub(super) fn skin(id: i32, parts: u8) -> CSetEntityMetadata {
    use pumpkin_data::tracked_data::player::PLAYER_MODE_CUSTOMISATION;
    let mut buf = Vec::with_capacity(4);
    let _ = Metadata::new(PLAYER_MODE_CUSTOMISATION, parts).write(&mut buf, &CURRENT_MC_VERSION);
    buf.put_u8(255);
    CSetEntityMetadata::new(id.into(), buf.into())
}

impl PlayerSpawnPackets {
    pub(super) fn encode(&mut self, packet: CSpawnEntity) -> Option<Bytes> {
        if let Some((last, bytes)) = &self.spawn
            && same_spawn(last, &packet)
        {
            return Some(bytes.clone());
        }
        let bytes = JavaClient::encode_packet(&packet).ok()?;
        self.spawn = Some((packet, bytes.clone()));
        Some(bytes)
    }

    pub(super) fn appearance(
        &mut self,
        id: i32,
        parts: u8,
        head_yaw: u8,
    ) -> Option<(Bytes, Bytes)> {
        if let Some(last) = &self.appearance
            && (last.parts, last.head_yaw) == (parts, head_yaw)
        {
            return Some((last.skin.clone(), last.head.clone()));
        }
        let skin = JavaClient::encode_packet(&skin(id, parts)).ok()?;
        let head = JavaClient::encode_packet(&CHeadRot::new(id.into(), head_yaw)).ok()?;
        self.appearance = Some(PlayerAppearance {
            parts,
            head_yaw,
            skin: skin.clone(),
            head: head.clone(),
        });
        Some((skin, head))
    }
}

fn available<T>(attempt: std::sync::TryLockResult<T>) -> Option<T> {
    match attempt {
        Ok(guard) => Some(guard),
        Err(std::sync::TryLockError::Poisoned(err)) => Some(err.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

impl TrackedEntity {
    // An inventory writer can broadcast while holding the slot lock. Waiting for it
    // with the pairing lock held would deadlock.
    pub(super) fn send_java_player_equipment(
        &self,
        viewer: &Arc<TrackingViewer>,
        client: &JavaClient,
        actor: &Player,
    ) {
        let inventory = &actor.inventory;
        let Some((main, gear)) = available(inventory.main_inventory.try_read()).and_then(|main| {
            available(inventory.entity_equipment.try_lock()).map(|gear| (main, gear))
        }) else {
            viewer
                .missing_equipment_snapshot
                .store(true, Ordering::Release);
            self.missing_pairing_snapshots
                .store(true, Ordering::Release);
            return;
        };

        let mut equipment = Vec::new();
        if let Some(stack) = main.get(usize::from(inventory.get_selected_slot()))
            && !stack.is_empty()
        {
            equipment.push((
                EquipmentSlot::MAIN_HAND.discriminant(),
                ItemStackSerializer::from(stack.clone()),
            ));
        }
        for (slot, stack) in &gear.equipment {
            if slot != &EquipmentSlot::MAIN_HAND && !stack.is_empty() {
                equipment.push((
                    slot.discriminant(),
                    ItemStackSerializer::from(stack.clone()),
                ));
            }
        }
        if !equipment.is_empty()
            && let Ok(data) =
                client.serialize_packet(&CSetEquipment::new(self.entity_id.into(), equipment))
        {
            self.enqueue_java_pairing(client, viewer, data, None);
        }
    }
}
