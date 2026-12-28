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
        // Sync the cursor (make it empty) to Bedrock client
        self.try_enqueue_client_packet(&CInventoryContent {
            container_id: VarUInt(59), // Cursor container ID
            slots: vec![NetworkItemStackDescriptor::default()],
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
