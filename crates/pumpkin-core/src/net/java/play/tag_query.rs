#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_protocol::java::{
    client::play::CTagQueryResponse,
    server::play::{SBlockEntityTagQuery, SEntityTagQuery},
};

impl JavaClient {
    pub fn handle_block_entity_tag_query(&self, player: &Player, packet: &SBlockEntityTagQuery) {
        if player.permission_lvl.load() < PermissionLvl::Two {
            return;
        }

        let world = player.world();
        let mut compound = NbtCompound::new();
        if world.can_inspect_block(self, packet.location)
            && Arc::ptr_eq(&world, &player.get_entity().world.load())
            && let Some(block_entity) = world.get_block_entity(&packet.location)
            && world.can_send_block_entity(packet.location, block_entity.as_ref())
        {
            block_entity.write_nbt(&mut compound);
        }

        let nbt_bytes = Nbt::new(String::new(), compound).write_unnamed();
        self.try_send_packet(&CTagQueryResponse::new(packet.transaction_id, &nbt_bytes));
    }

    pub fn handle_entity_tag_query(&self, player: &Player, packet: &SEntityTagQuery) {
        if player.permission_lvl.load() < PermissionLvl::Two {
            return;
        }

        let mut compound = NbtCompound::new();
        if let Some(entity) = player.world().get_entity_by_id(packet.entity_id.0) {
            entity.write_nbt(&mut compound);
        }

        let nbt_bytes = Nbt::new(String::new(), compound).write_unnamed();
        self.try_send_packet(&CTagQueryResponse::new(packet.transaction_id, &nbt_bytes));
    }
}
