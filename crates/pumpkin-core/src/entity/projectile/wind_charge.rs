use crate::entity::projectile::owner::ProjectileOwner;
use pumpkin_data::damage::DamageType;
use pumpkin_data::entity::EntityType;
use pumpkin_data::tag;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::VarInt;
use pumpkin_util::math::vector3::Vector3;
use std::sync::LazyLock;
use std::{
    f64,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
    },
};

use crate::{
    entity::{
        Entity, EntityBase,
        living::LivingEntity,
        projectile::{HurtingProjectile, ProjectileHit, ThrownItemEntity},
    },
    server::Server,
    world::SimpleExplosionDamageCalculator,
};

const DEFAULT_DEFLECT_COOLDOWN: u8 = 5;
const INITIAL_ACCELERATION_POWER: f64 = 0.0;
pub const WIND_CHARGE_GRAVITY: f64 = 0.0;

enum WindChargeKind {
    Normal { deflect_cooldown: AtomicU8 },
    Breeze,
}

pub struct WindChargeEntity {
    kind: WindChargeKind,
    thrown_item_entity: HurtingProjectile,
}

/// Wind charges keep their speed, in air and in water.
const INERTIA: f64 = 1.0;
/// How far above the build limit a wind charge bursts on its own.
const MAX_HEIGHT_ABOVE_WORLD: i32 = 30;

pub static WIND_CHARGE_EXPLOSION_DAMAGE_CALCULATOR: LazyLock<Arc<SimpleExplosionDamageCalculator>> =
    LazyLock::new(|| {
        Arc::new(SimpleExplosionDamageCalculator::new(
            true,
            false,
            Some(1.22),
            Some(&tag::Block::MINECRAFT_BLOCKS_WIND_CHARGE_EXPLOSIONS),
        ))
    });

pub static BREEZE_WIND_CHARGE_EXPLOSION_DAMAGE_CALCULATOR: LazyLock<
    Arc<SimpleExplosionDamageCalculator>,
> = LazyLock::new(|| {
    Arc::new(SimpleExplosionDamageCalculator::new(
        true,
        false,
        None,
        Some(&tag::Block::MINECRAFT_BLOCKS_WIND_CHARGE_EXPLOSIONS),
    ))
});

impl WindChargeEntity {
    #[must_use]
    pub const fn new_normal(thrown_item_entity: ThrownItemEntity) -> Self {
        Self {
            kind: WindChargeKind::Normal {
                deflect_cooldown: AtomicU8::new(DEFAULT_DEFLECT_COOLDOWN),
            },
            thrown_item_entity: HurtingProjectile::new(
                thrown_item_entity,
                INITIAL_ACCELERATION_POWER,
            ),
        }
    }

    #[must_use]
    pub const fn new_breeze(thrown_item_entity: ThrownItemEntity) -> Self {
        Self {
            kind: WindChargeKind::Breeze,
            thrown_item_entity: HurtingProjectile::new(
                thrown_item_entity,
                INITIAL_ACCELERATION_POWER,
            ),
        }
    }

    pub const fn deflect_cooldown(&self) -> Option<&AtomicU8> {
        if let WindChargeKind::Normal {
            deflect_cooldown, ..
        } = &self.kind
        {
            Some(deflect_cooldown)
        } else {
            None
        }
    }

    pub fn create_explosion(&self, position: Vector3<f64>) {
        let world = self.get_entity().world.load();
        let (power, calculator, sound, is_normal) = match self.kind {
            WindChargeKind::Normal { .. } => (
                1.2,
                WIND_CHARGE_EXPLOSION_DAMAGE_CALCULATOR.clone(),
                pumpkin_data::sound::Sound::EntityWindChargeWindBurst,
                true,
            ),
            WindChargeKind::Breeze => (
                3.0,
                BREEZE_WIND_CHARGE_EXPLOSION_DAMAGE_CALCULATOR.clone(),
                pumpkin_data::sound::Sound::EntityBreezeWindBurst,
                false,
            ),
        };
        let mut explosion = crate::world::Explosion::new(
            power,
            position,
            world.get_block_interaction(crate::world::ExplosionInteraction::Trigger),
        )
        .with_source(self)
        .with_damage_calculator(calculator)
        .with_particles_and_sound(
            pumpkin_data::particle::Particle::GustEmitterSmall,
            pumpkin_data::particle::Particle::GustEmitterLarge,
            sound,
        );
        if is_normal {
            explosion = explosion.from_wind_charge();
        }
        world.run_explosion(&explosion);
    }
}

impl EntityBase for WindChargeEntity {
    fn push_from_explosion(&self, _knockback: Vector3<f64>) {
        // AbstractWindCharge ignores the push but still takes part in owner redirection.
    }

    fn clear_motion_on_chunk_load(&self) {
        // Charges resume flight with their saved motion.
    }

    fn can_hit(&self) -> bool {
        super::is_redirectable(self.get_entity())
    }

    fn can_be_deflected(&self) -> bool {
        self.deflect_cooldown()
            .is_none_or(|cooldown| cooldown.load(Ordering::Relaxed) == 0)
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.thrown_item_entity.owner)
    }

    fn java_spawn_data(&self) -> VarInt {
        VarInt(
            self.get_owner_entity()
                .map_or(0, |owner| owner.get_entity().entity_id),
        )
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        self.thrown_item_entity.write_nbt(nbt);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        // Older Pumpkin saves omitted the field and loaded charges with zero acceleration.
        self.thrown_item_entity
            .read_nbt_with_default(nbt, INITIAL_ACCELERATION_POWER);
    }

    fn on_deflection(&self, by_attack: bool) {
        self.thrown_item_entity.on_deflection(by_attack);
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        let entity = self.get_entity();
        if entity.block_pos.load().0.y > entity.world.load().get_top_y() + MAX_HEIGHT_ABOVE_WORLD {
            self.create_explosion(entity.pos.load());
            entity.remove();
            return;
        }
        self.thrown_item_entity
            .process_tick(caller, server, INERTIA, INERTIA, false, |other| {
                let other_type = other.get_entity().entity_type;
                other_type != &EntityType::WIND_CHARGE
                    && other_type != &EntityType::BREEZE_WIND_CHARGE
                    && other_type != &EntityType::END_CRYSTAL
            });

        if let Some(cooldown) = self.deflect_cooldown() {
            let cooldown_ticks = cooldown.load(Ordering::Relaxed);
            if cooldown_ticks > 0 {
                cooldown.store(cooldown_ticks - 1, Ordering::Relaxed);
            }
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.thrown_item_entity.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn on_hit(&self, hit: ProjectileHit) {
        match hit {
            ProjectileHit::Entity {
                ref entity,
                hit_pos,
                ..
            } => {
                let world = self.get_entity().world.load();
                let owner = self
                    .thrown_item_entity
                    .owner
                    .get(&world)
                    .filter(|owner| owner.get_living_entity().is_some());
                if let Some(owner) = owner.as_deref().and_then(EntityBase::get_living_entity) {
                    owner.set_last_hurt_mob(entity.as_ref());
                }
                entity.damage_with_context(
                    entity.as_ref(),
                    1.0,
                    DamageType::WIND_CHARGE,
                    Some(hit_pos),
                    Some(self),
                    owner.as_deref(),
                );
                self.create_explosion(self.get_entity().pos.load());
            }
            ProjectileHit::Block { face, hit_pos, .. } => {
                // Bursts a little in front of the face it hit.
                let normal = face.to_offset().to_f64() * 0.25;
                self.create_explosion(hit_pos + normal);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{ai::test_support, r#type::load_entity};

    use crate::entity::player::Player;
    use crate::entity::projectile_deflection::{ProjectileDeflection, deflect};
    use crate::plugin::{
        BoxFuture, EventPriority, EventRwHandler, server::packet::PacketSentEvent,
    };
    use crate::server::Server;
    use crate::world::{World, entity_tracker::TrackedEntity};
    use pumpkin_data::{
        dimension::Dimension,
        packet::{CURRENT_MC_VERSION, clientbound::play::PROJECTILE_POWER},
    };
    use pumpkin_protocol::{
        MultiVersionJavaPacket,
        java::{
            client::play::{CKeepAlive, CSpawnEntity},
            packet_decoder::TCPNetworkDecoder,
        },
        ser::NetworkReadExt,
    };
    use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
    use std::num::NonZeroU8;
    use std::sync::atomic::AtomicBool;
    use test_support::read_java_packets_through_marker;
    use tokio::io::BufReader;
    use uuid::Uuid;

    struct RepairViewer {
        tracked: Arc<TrackedEntity>,
        viewer: Uuid,
        repaired: AtomicBool,
    }

    impl EventRwHandler<PacketSentEvent> for RepairViewer {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {
                if event.packet_id == PROJECTILE_POWER.0
                    && event.player.gameprofile.id == self.viewer
                    && !self.repaired.swap(true, Ordering::Relaxed)
                {
                    self.tracked.forget_player(&event.player);
                    self.tracked.add_pairing(&event.player);
                }
            })
        }
    }

    fn charge_viewer(
        server: &Arc<Server>,
        world: &Arc<World>,
        position: Vector3<f64>,
        name: &str,
    ) -> Result<(Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
        let (viewer, peer) = test_support::java_sound_recipient(server, world, name)?;
        viewer.get_entity().set_pos(position);
        let chunk = viewer.get_entity().chunk_pos.load();
        viewer.watched_section.store(Cylindrical::new(
            chunk,
            NonZeroU8::new(8).ok_or("Missing view distance")?,
        ));
        viewer
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mark_sent_out_of_band(chunk);
        Ok((viewer, peer))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deflected_breeze_charge_preserves_java_tracking_session_and_owner_data()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let position = Vector3::new(8.5, 64.0, 8.5);
        let charge = load_entity(
            &EntityType::BREEZE_WIND_CHARGE,
            position,
            &NbtCompound::new(),
            &world,
        );
        let entity = charge.get_entity();
        let (viewer, viewer_peer) = charge_viewer(&server, &world, position, "ChargeViewer")?;
        let (repaired, repaired_peer) = charge_viewer(&server, &world, position, "RepairViewer")?;
        world.entity_tracker.add_entity(&charge, &world);
        let tracked = world
            .entity_tracker
            .get_tracked_entity(entity.entity_id)
            .ok_or("Untracked charge")?;
        assert!(tracked.is_seen_by(&viewer.gameprofile.id));
        assert!(tracked.is_seen_by(&repaired.gameprofile.id));
        let repair = Arc::new(RepairViewer {
            tracked: tracked.clone(),
            viewer: repaired.gameprofile.id,
            repaired: AtomicBool::new(false),
        });
        server
            .plugin_manager
            .register_blocking(repair.clone(), EventPriority::Normal, None);

        assert!(deflect(
            charge.as_ref(),
            ProjectileDeflection::AimDeflect,
            Some(viewer.as_ref()),
            Some(viewer.gameprofile.id),
            true,
            Vector3::new(1.0, 1.0, 1.0)
        ));
        assert!(repair.repaired.load(Ordering::Relaxed));

        let viewer_client = viewer.client.java().ok_or("Missing Java viewer")?;
        assert!(viewer_client.try_send_packet(&CKeepAlive::new(1)));
        let packets = read_java_packets_through_marker(
            &mut TCPNetworkDecoder::new(BufReader::new(viewer_peer)),
            CURRENT_MC_VERSION,
            1,
        )
        .await?;
        let powers = packets
            .iter()
            .filter(|packet| packet.id == PROJECTILE_POWER.0)
            .map(|packet| {
                let mut payload = packet.payload.as_ref();
                Ok::<_, pumpkin_protocol::ser::ReadingError>((
                    payload.get_var_int()?.0,
                    payload.get_f64()?,
                ))
            })
            .collect::<Result<Vec<_>, _>>()?;
        assert_eq!(powers, [(entity.entity_id, 0.1)]);

        let (late, late_peer) = charge_viewer(&server, &world, position, "LateViewer")?;
        world
            .entity_tracker
            .pair_new_player_with_tracked_entities(&late, &world);
        for (player, peer, expected_owners) in [
            (
                repaired,
                repaired_peer,
                vec![0, viewer.get_entity().entity_id],
            ),
            (late, late_peer, vec![viewer.get_entity().entity_id]),
        ] {
            let client = player.client.java().ok_or("Missing Java viewer")?;
            assert!(client.try_send_packet(&CKeepAlive::new(1)));
            let packets = read_java_packets_through_marker(
                &mut TCPNetworkDecoder::new(BufReader::new(peer)),
                CURRENT_MC_VERSION,
                1,
            )
            .await?;
            assert!(packets.iter().all(|packet| packet.id != PROJECTILE_POWER.0));
            let mut owners = Vec::new();
            for packet in packets
                .iter()
                .filter(|packet| packet.id == CSpawnEntity::to_id(CURRENT_MC_VERSION))
            {
                let spawn =
                    CSpawnEntity::read_packet_data(packet.payload.as_ref(), &CURRENT_MC_VERSION)?;
                if spawn.entity_id.0 == entity.entity_id {
                    owners.push(spawn.data.0);
                }
            }
            assert_eq!(owners, expected_owners);
        }
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn old_wind_charges_load_without_acceleration_and_keep_explicit_values()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = test_support::world(&folder);
        let position = Vector3::new(0.0, 64.0, 0.0);

        for (entity_type, default_power) in [
            (&EntityType::WIND_CHARGE, 0.0),
            (&EntityType::BREEZE_WIND_CHARGE, 0.0),
            (&EntityType::FIREBALL, 0.1),
        ] {
            for saved_power in [None, Some(0.0), Some(0.05), Some(0.1)] {
                let mut nbt = NbtCompound::new();
                if let Some(power) = saved_power {
                    nbt.put_double("acceleration_power", power);
                }
                let entity = load_entity(entity_type, position, &nbt, &world);
                let mut output = NbtCompound::new();
                entity.write_custom_nbt(&mut output);
                assert_eq!(
                    output.get_double("acceleration_power").map(f64::to_bits),
                    Some(saved_power.unwrap_or(default_power).to_bits()),
                    "{} with saved acceleration {saved_power:?}",
                    entity_type.resource_name,
                );
            }
        }

        world.level.shutdown().await;
        Ok(())
    }
}
