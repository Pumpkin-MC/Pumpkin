#[allow(clippy::wildcard_imports)]
use super::*;

impl PendingConnection {
    /// Registries and tags are sent in the 26.3 format; for older clients the multiversion
    /// plugin rewrites them in `JavaConnectionPacketSentEvent`.
    pub async fn handle_known_packs(&mut self, server: &Server) {
        let version = CURRENT_MC_VERSION;
        // Dialogs (and therefore quick actions) only exist for 1.21.6+ clients.
        let supports_dialogs =
            self.version.load() >= pumpkin_util::version::JavaMinecraftVersion::V_1_21_6;
        let mut synced = server.datapack_manager.get_all_synced_registries();
        let quick_action_id = if supports_dialogs {
            crate::quick_actions::append_registry(&mut synced, version)
        } else {
            None
        };
        for reg in &synced {
            self.send_packet_now(&CRegistryData::new(&reg.registry_id, &reg.registry_entries))
                .await;
        }
        let mut dynamic = server
            .datapack_manager
            .collect_dynamic_network_tags(&synced);
        if let Some(raw_id) = quick_action_id {
            crate::quick_actions::merge_tag(&mut dynamic, raw_id);
        }
        let mut tags = Vec::new();
        for &key in pumpkin_data::tag::RegistryKey::NETWORK_KEYS {
            if pumpkin_data::tag::get_registry_key_tags(version, key)
                .is_some_and(|map| !map.is_empty())
                || dynamic.has_category(key)
            {
                tags.push(key);
            }
        }
        self.send_packet_now(&CUpdateTags::new_with_dynamic(&tags, &dynamic))
            .await;
        self.send_packet_now(&CFinishConfig).await;
    }
}
