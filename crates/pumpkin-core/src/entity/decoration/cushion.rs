use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

use pumpkin_data::damage::DamageType;
use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, tag};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::client::play::Metadata;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::version::JavaMinecraftVersion;

use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase, living::LivingEntity};
use crate::server::Server;

pub struct CushionEntity {
    pub entity: Entity,
    color: AtomicU8,
    ticks_since_last_check: AtomicU8,
}

impl CushionEntity {
    const CHECK_INTERVAL: u8 = 100;

    pub const fn new(entity: Entity, color: u8) -> Self {
        Self {
            entity,
            color: AtomicU8::new(color),
            ticks_since_last_check: AtomicU8::new(0),
        }
    }

    pub fn color(&self) -> u8 {
        self.color.load(Ordering::Relaxed)
    }

    pub fn set_color(&self, color: u8) {
        self.color.store(color, Ordering::Relaxed);
        self.sync_color();
    }

    fn sync_color(&self) {
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::cushion::COLOR,
            VarInt(i32::from(self.color())),
        );
    }

    #[must_use]
    pub const fn item_for_color(color: u8) -> &'static Item {
        match color {
            0 => &Item::WHITE_CUSHION,
            1 => &Item::ORANGE_CUSHION,
            2 => &Item::MAGENTA_CUSHION,
            3 => &Item::LIGHT_BLUE_CUSHION,
            4 => &Item::YELLOW_CUSHION,
            5 => &Item::LIME_CUSHION,
            6 => &Item::PINK_CUSHION,
            7 => &Item::GRAY_CUSHION,
            8 => &Item::LIGHT_GRAY_CUSHION,
            9 => &Item::CYAN_CUSHION,
            10 => &Item::PURPLE_CUSHION,
            11 => &Item::BLUE_CUSHION,
            12 => &Item::BROWN_CUSHION,
            13 => &Item::GREEN_CUSHION,
            14 => &Item::RED_CUSHION,
            _ => &Item::BLACK_CUSHION,
        }
    }

    #[must_use]
    pub fn color_from_item(item: &Item) -> u8 {
        for (id, comp) in item.components {
            if *id == pumpkin_data::data_component::DataComponent::CushionColor {
                return pumpkin_data::data_component_impl::get::<
                    pumpkin_data::data_component_impl::CushionColorImpl,
                >(*comp)
                .color
                .id();
            }
        }
        0
    }

    #[must_use]
    pub fn color_from_stack(stack: &ItemStack) -> u8 {
        stack
            .get_data_component::<pumpkin_data::data_component_impl::CushionColorImpl>()
            .map_or_else(|| Self::color_from_item(stack.get_item()), |c| c.color.id())
    }

    fn show_breaking_particles(&self) {
        let wool = match self.color() {
            0 => &Block::WHITE_WOOL,
            1 => &Block::ORANGE_WOOL,
            2 => &Block::MAGENTA_WOOL,
            3 => &Block::LIGHT_BLUE_WOOL,
            4 => &Block::YELLOW_WOOL,
            5 => &Block::LIME_WOOL,
            6 => &Block::PINK_WOOL,
            7 => &Block::GRAY_WOOL,
            8 => &Block::LIGHT_GRAY_WOOL,
            9 => &Block::CYAN_WOOL,
            10 => &Block::PURPLE_WOOL,
            11 => &Block::BLUE_WOOL,
            12 => &Block::BROWN_WOOL,
            13 => &Block::GREEN_WOOL,
            14 => &Block::RED_WOOL,
            _ => &Block::BLACK_WOOL,
        };
        let entity = &self.entity;
        let pos = entity.pos.load();
        let width = entity.width();
        let height = entity.height();
        entity.world.load().spawn_block_particle(
            Vector3::new(pos.x, pos.y + f64::from(height) * (2.0 / 3.0), pos.z),
            Vector3::new(width / 4.0, height / 4.0, width / 4.0),
            0.05,
            10,
            wool.default_state.id.as_u16(),
        );
    }

    pub fn destroy_if_in_fire(&self) {
        let entity = &self.entity;
        if !entity.is_alive() {
            return;
        }
        let bounds = entity.bounding_box.load().next_deflated();
        let world = entity.world.load();
        for pos in BlockPos::between_closed(bounds.min_block_pos(), BlockPos::floored_v(bounds.max))
        {
            let block = world.get_block(&pos);
            if block.has_tag(&tag::Block::MINECRAFT_FIRE) {
                self.damage(self, 1.0, DamageType::IN_FIRE);
                break;
            }
        }
    }

    fn drop_and_remove(&self, caused_by: Option<&dyn EntityBase>) {
        let entity = &self.entity;
        let world = entity.world.load();
        world.play_sound(
            Sound::EntityCushionBreak,
            SoundCategory::Blocks,
            &entity.pos.load(),
        );
        self.show_breaking_particles();
        if matches!(
            world.get_game_rule(&GameRule::EntityDrops),
            GameRuleValue::Bool(true)
        ) && !caused_by
            .and_then(EntityBase::get_player)
            .is_some_and(Player::is_creative)
        {
            world.drop_stack(
                &entity.block_pos.load(),
                ItemStack::new(1, Self::item_for_color(self.color())),
            );
        }
        entity.remove();
    }
}

impl EntityBase for CushionEntity {
    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        super::attachment_ignores_explosion(explosion, world)
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn init_data_tracker(&self) {
        self.sync_color();
    }

    /// The colour has to ride along with the spawn packet; a client seeing the
    /// cushion for the first time never got the tracked data update.
    fn java_spawn_metadata(&self, version: JavaMinecraftVersion) -> Option<Box<[u8]>> {
        let mut metadata = Vec::new();
        Metadata::new(
            pumpkin_data::tracked_data::cushion::COLOR,
            VarInt(i32::from(self.color())),
        )
        .write(&mut metadata, &version)
        .ok()?;
        metadata.push(255);
        Some(metadata.into_boxed_slice())
    }

    fn tick(&self, _caller: &dyn EntityBase, _server: &Server) {
        // BlockAttachedEntity.tick checks the counter before incrementing it.
        if self.ticks_since_last_check.fetch_add(1, Ordering::Relaxed) >= Self::CHECK_INTERVAL {
            self.ticks_since_last_check.store(0, Ordering::Relaxed);
            self.destroy_if_in_fire();
        }
    }

    fn on_passenger_removed(&self, _passenger: &dyn EntityBase, _is_last_passenger: bool) {
        // Passengers ejected because the cushion is being removed stay silent.
        if !self.entity.is_removed() && !self.entity.is_silent() {
            self.entity.play_sound(Sound::EntityCushionGetUp);
        }
    }

    fn can_hit(&self) -> bool {
        self.entity.is_alive()
    }

    fn is_collidable(&self, _entity: Option<&dyn EntityBase>) -> bool {
        true
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_byte("Color", self.color() as i8);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        if let Some(color) = nbt.get_byte("Color") {
            self.set_color(color as u8);
        }
    }

    fn interact(&self, player: &Arc<Player>, _item_stack: &mut ItemStack) -> bool {
        if player.get_entity().is_sneaking() {
            return false;
        }
        if player.get_entity().has_vehicle() {
            return false;
        }
        if !self
            .entity
            .passengers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
        {
            return false;
        }

        let world = self.entity.world.load();
        let Some(vehicle) = world.get_entity_by_id(self.entity.entity_id) else {
            return false;
        };
        let Some(passenger) = world.get_player_by_id(player.entity_id()) else {
            return false;
        };

        world.play_sound(
            Sound::EntityCushionSit,
            SoundCategory::Blocks,
            &self.entity.pos.load(),
        );
        self.entity
            .add_passenger(vehicle, passenger as Arc<dyn EntityBase>);
        true
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        _amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }
        self.drop_and_remove(cause);
        true
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::{
        java_sound_recipient, read_java_packets_through_marker, server,
    };
    use pumpkin_data::packet::{CURRENT_MC_VERSION, clientbound::play::SOUND};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_protocol::java::{client::play::CKeepAlive, packet_decoder::TCPNetworkDecoder};
    use pumpkin_protocol::ser::NetworkReadExt;
    use pumpkin_util::GameMode;
    use pumpkin_util::math::vector2::Vector2;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn entity_drops_controls_items_without_preventing_destruction()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = java_sound_recipient(&server, &world, "CushionBreaker")?;
        for (drops_enabled, gamemode, expected_drops) in [
            (false, GameMode::Survival, 0),
            (true, GameMode::Creative, 0),
            (true, GameMode::Survival, 1),
        ] {
            player.gamemode.store(gamemode);
            assert!(
                world.set_game_rule(&GameRule::EntityDrops, GameRuleValue::Bool(drops_enabled))
            );
            let items_before = world
                .entities
                .load()
                .iter()
                .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
                .count();
            let cushion = CushionEntity::new(
                Entity::new(
                    world.clone(),
                    Vector3::new(0.5, 64.0, 0.5),
                    &EntityType::CUSHION,
                ),
                0,
            );
            assert!(cushion.damage_with_context(
                &cushion,
                1.0,
                DamageType::PLAYER_ATTACK,
                None,
                Some(player.as_ref()),
                Some(player.as_ref()),
            ));
            assert!(cushion.entity.is_removed());
            let items_after = world
                .entities
                .load()
                .iter()
                .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
                .count();
            assert_eq!(items_after - items_before, expected_drops);
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fire_added_after_placement_breaks_cushions_only_when_overlapping()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        for fire in [&Block::FIRE, &Block::SOUL_FIRE] {
            let pos = BlockPos::new(0, 64, 0);
            world.set_block_state(
                &pos,
                Block::AIR.default_state.id,
                BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
            let inside = Arc::new(CushionEntity::new(
                Entity::new(
                    world.clone(),
                    Vector3::new(0.5, 64.0, 0.5),
                    &EntityType::CUSHION,
                ),
                0,
            ));
            let touching = Arc::new(CushionEntity::new(
                Entity::new(
                    world.clone(),
                    Vector3::new(
                        1.0 + f64::from(EntityType::CUSHION.dimension[0]) / 2.0,
                        64.0,
                        0.5,
                    ),
                    &EntityType::CUSHION,
                ),
                0,
            ));
            world.spawn_entity(inside.clone());
            world.spawn_entity(touching.clone());
            assert!(inside.entity.is_alive());

            world.set_block_state(
                &pos,
                fire.default_state.id,
                BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
            );
            for _ in 0..100 {
                inside.tick(inside.as_ref(), &server);
                touching.tick(touching.as_ref(), &server);
            }
            assert!(inside.entity.is_alive());
            inside.tick(inside.as_ref(), &server);
            touching.tick(touching.as_ref(), &server);
            assert!(inside.entity.is_removed());
            assert!(touching.entity.is_alive());
            touching.entity.remove();

            let placed_in_fire = Arc::new(CushionEntity::new(
                Entity::new(
                    world.clone(),
                    Vector3::new(0.5, 64.0, 0.5),
                    &EntityType::CUSHION,
                ),
                0,
            ));
            world.spawn_entity(placed_in_fire.clone());
            placed_in_fire.tick(placed_in_fire.as_ref(), &server);
            assert!(placed_in_fire.entity.is_alive());
            placed_in_fire.entity.set_invulnerable(true);
            placed_in_fire.destroy_if_in_fire();
            assert!(placed_in_fire.entity.is_alive());
            placed_in_fire.entity.set_invulnerable(false);
            placed_in_fire
                .entity
                .set_damage_immunity(DamageType::IN_FIRE, true);
            placed_in_fire.destroy_if_in_fire();
            assert!(placed_in_fire.entity.is_alive());
            placed_in_fire
                .entity
                .set_damage_immunity(DamageType::IN_FIRE, false);
            placed_in_fire.destroy_if_in_fire();
            assert!(placed_in_fire.entity.is_removed());
        }
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fire_destroys_cushion_with_tiny_overlap() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);

        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let pos = BlockPos::new(1, 64, 0);

        world.set_block_state(
            &pos,
            Block::FIRE.default_state.id,
            BlockFlags::SKIP_BLOCK_ADDED_CALLBACK | BlockFlags::UPDATE_KNOWN_SHAPE,
        );

        let cushion_width = f64::from(EntityType::CUSHION.dimension[0]);

        // The cushion overlaps the fire block by only 5e-10.
        let cushion = Arc::new(CushionEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(1.0 - cushion_width / 2.0 + 5e-10, 64.0, 0.5),
                &EntityType::CUSHION,
            ),
            0,
        ));

        world.spawn_entity(cushion.clone());

        cushion.destroy_if_in_fire();

        assert!(
            cushion.entity.is_removed(),
            "Cushion should be destroyed when its bounding box overlaps fire by 5e-10"
        );

        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn get_up_sound_plays_on_dismount_but_not_when_removed()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, peer) = java_sound_recipient(&server, &world, "CushionSitter")?;
        let client = player.client.java().ok_or("missing Java client")?;
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        // Registry sound holders use the sound ID plus one on the wire.
        let get_up_id = i32::from(Sound::EntityCushionGetUp as u16) + 1;

        // Player stands up from a cushion that stays in the world, then sits on one that breaks.
        for (marker, break_cushion, expected) in [(1, false, 1), (2, true, 0)] {
            let pos = Vector3::new(0.5, 64.0, 0.5);
            player.get_entity().set_pos(pos);
            let cushion = Arc::new(CushionEntity::new(
                Entity::new(world.clone(), pos, &EntityType::CUSHION),
                0,
            ));
            assert!(world.spawn_entity(cushion.clone()));
            assert!(
                cushion
                    .entity
                    .add_passenger(cushion.clone(), player.clone() as Arc<dyn EntityBase>)
            );

            if break_cushion {
                cushion.entity.remove();
            } else {
                assert!(cushion.entity.remove_passenger(player.entity_id()));
            }
            assert!(!player.get_entity().has_vehicle());

            assert!(client.try_send_packet(&CKeepAlive::new(marker)));
            let packets =
                read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker).await?;
            let get_up_sounds = packets
                .iter()
                .filter(|packet| packet.id == SOUND.0)
                .filter(|packet| {
                    packet
                        .payload
                        .as_ref()
                        .get_var_int()
                        .is_ok_and(|id| id.0 == get_up_id)
                })
                .count();
            assert_eq!(get_up_sounds, expected, "break_cushion: {break_cushion}");
        }

        server.shutdown().await;
        Ok(())
    }
}
