#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_data::screen::WindowType;

impl BedrockClient {
    pub fn handle_container_close(&self, player: &Arc<Player>, packet: &SContainerClose) {
        let personal = matches!(packet.container_id, 0 | 0xff);
        let was_inventory = personal && self.inventory_opened.swap(false, Ordering::Relaxed);
        let screen = player
            .current_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let (window_type, screen_id) = {
            let screen = screen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            (screen.window_type(), screen.sync_id())
        };
        // Merchant screens close with -1 instead of their own ID.
        let sync_id = match packet.container_id {
            0xff if !was_inventory && window_type == Some(WindowType::Merchant) => screen_id,
            0xff => 0,
            id => id,
        };
        let closed = player.close_client_screen(i32::from(sync_id));

        self.try_enqueue_client_packet(&SContainerClose {
            container_id: packet.container_id,
            container_type: packet.container_type,
            server_initiated_close: false,
        });

        if closed {
            self.sync_after_container_close(player);
        }
    }

    pub(crate) fn sync_after_container_close(&self, player: &Player) {
        // Close listeners can open a different menu and put an item on its cursor.
        let cursor = {
            let screen = player
                .current_screen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let handler = screen
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let stack = handler
                .get_behaviour()
                .cursor_stack
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            NetworkItemStackDescriptor::from(&*stack)
        };
        self.try_enqueue_client_packet(&CInventoryContent {
            container_id: VarUInt(59),
            slots: vec![cursor],
            full_container_name: FullContainerName {
                container_name: ContainerName::Cursor,
                dynamic_id: None,
            },
            storage_item: NetworkItemStackDescriptor::default(),
        });

        // Sync the inventory content to Bedrock client
        let slots = player
            .inventory()
            .main_inventory
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(NetworkItemStackDescriptor::from)
            .collect();
        self.try_enqueue_client_packet(&CInventoryContent {
            container_id: VarUInt(0), // player inventory
            slots,
            full_container_name: FullContainerName {
                container_name: ContainerName::Inventory,
                dynamic_id: None,
            },
            storage_item: NetworkItemStackDescriptor::default(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        net::{
            ClientPlatform, GameProfile, PlayerConfig,
            bedrock::nethernet::{test_client, test_packets},
        },
        plugin::{
            BoxFuture, EventPriority, EventRwHandler, player::inventory_close::InventoryCloseEvent,
        },
        server::Server,
        test_support::TestServer,
    };
    use pumpkin_data::{dimension::Dimension, item::Item};
    use pumpkin_protocol::{packet::Packet, serial::PacketRead};
    use pumpkin_util::GameMode;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn close_sync_preserves_replacement_cursor() -> Result<(), Box<dyn std::error::Error>> {
        struct Replace;
        impl EventRwHandler<InventoryCloseEvent> for Replace {
            fn handle<'a>(
                &'a self,
                _: &'a Arc<Server>,
                event: &'a mut InventoryCloseEvent,
            ) -> BoxFuture<'a, ()> {
                Box::pin(async move {
                    assert!(event.player.open_ender_chest().is_some());
                    let screen = event.player.current_screen_handler.lock().unwrap().clone();
                    *screen
                        .lock()
                        .unwrap()
                        .get_behaviour()
                        .cursor_stack
                        .lock()
                        .unwrap() = ItemStack::new(3, &Item::EMERALD);
                })
            }
        }

        let server = TestServer::new();
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let client = test_client(&server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: uuid::Uuid::new_v4(),
                name: "Viewer".into(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        assert!(server.admit_player(&world, &player));
        server
            .plugin_manager
            .register_blocking(Arc::new(Replace), EventPriority::Normal, None);
        client.handle_container_close(
            &player,
            &SContainerClose {
                container_id: 0,
                container_type: 0xff,
                server_initiated_close: false,
            },
        );

        let mut cursor = None;
        for packet in test_packets(&client).await {
            let mut payload = packet.as_ref();
            if VarUInt::read(&mut payload)?.0 as i32 == CInventoryContent::PACKET_ID
                && VarUInt::read(&mut payload)?.0 == 59
            {
                assert_eq!(VarUInt::read(&mut payload)?.0, 1);
                cursor = Some(NetworkItemStackDescriptor::read(&mut payload)?);
            }
        }
        let cursor = cursor.ok_or("missing cursor packet")?;
        assert_eq!(cursor.stack_size, 3);
        assert_eq!(
            cursor.id,
            NetworkItemStackDescriptor::from(&ItemStack::new(3, &Item::EMERALD)).id
        );
        Ok(())
    }
}
