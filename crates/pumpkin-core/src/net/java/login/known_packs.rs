use super::{
    CFinishConfig, CRegistryData, CURRENT_MC_VERSION, CUpdateTags, PendingConnection, Server,
};
use crate::{data::datapack::DatapackManager, net::java::JavaClient};
use bytes::Bytes;
use pumpkin_protocol::{
    CompressionLevel, CompressionThreshold, MAX_PACKET_SIZE,
    java::packet_encoder::TCPNetworkEncoder,
};

type Compression = Option<(CompressionThreshold, CompressionLevel)>;

/// Registry IDs freeze at first login. Data pack reloads can still change tags and test instances.
pub(crate) struct RegistryFrames {
    load: u64,
    compression: Compression,
    bytes: Option<Bytes>,
}

impl RegistryFrames {
    fn matches(&self, load: u64, compression: Compression) -> bool {
        self.load == load && self.compression == compression
    }

    pub(crate) fn get(
        cache: &mut Option<Self>,
        packs: &DatapackManager,
        compression: Compression,
    ) -> Option<Bytes> {
        let load = pumpkin_data::loaded_tags::load_count();
        if let Some(batch) = cache
            && batch.matches(load, compression)
        {
            return batch.bytes.clone();
        }
        let bytes = Self::build(packs, compression);
        if pumpkin_data::loaded_tags::load_count() == load {
            // Cache `None` to avoid rebuilding an oversized batch on every login.
            *cache = Some(Self {
                load,
                compression,
                bytes: bytes.clone(),
            });
        }
        bytes
    }

    fn build(packs: &DatapackManager, compression: Compression) -> Option<Bytes> {
        let mut encoder = TCPNetworkEncoder::new(tokio::io::sink());
        if let Some(settings) = compression {
            encoder.set_compression(settings);
        }
        let mut frames = Vec::new();
        let mut append = |packet: Bytes| {
            encoder.frame_packet(&packet, &mut frames).ok()?;
            (frames.len() <= MAX_PACKET_SIZE as usize).then_some(())
        };
        for reg in packs.get_all_synced_registries() {
            append(
                JavaClient::encode_packet(&CRegistryData::new(
                    &reg.registry_id,
                    &reg.registry_entries,
                ))
                .ok()?,
            )?;
        }
        let tags = pumpkin_data::loaded_tags::snapshot();
        append(JavaClient::encode_packet(&CUpdateTags::new(&tags)).ok()?)?;
        Some(Bytes::from(frames))
    }
}

impl PendingConnection {
    /// Sends registries and tags before finishing configuration.
    /// Older clients need the multiversion plugin to translate each packet separately.
    pub async fn handle_known_packs(&mut self, server: &Server) {
        if self.version.load() == CURRENT_MC_VERSION
            && let Some(frames) = server.registry_frames(self.network_writer.compression_settings())
        {
            if let Err(err) = self.network_writer.write_shared_frames(&frames).await {
                tracing::warn!("Failed to send registries to client {}: {err}", self.id);
                self.close();
                return;
            }
        } else {
            let (synced, tags) = server.synced_registries_and_tags();
            for reg in &synced {
                self.send_packet_now(&CRegistryData::new(&reg.registry_id, &reg.registry_entries))
                    .await;
            }
            self.send_packet_now(&CUpdateTags::new(&tags)).await;
        }
        self.finish_config_sent = true;
        self.send_packet_now(&CFinishConfig).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use pumpkin_protocol::{
        MultiVersionJavaPacket,
        java::packet_decoder::TCPNetworkDecoder,
        ser::{NetworkReadExt, NetworkReadSliceExt},
    };

    #[test]
    fn a_streaming_pack_stays_uncached_until_the_load_or_settings_change() {
        let batch = RegistryFrames {
            load: 11,
            compression: Some((256, 3)),
            bytes: None,
        };
        assert!(batch.matches(11, Some((256, 3))));
        assert!(!batch.matches(12, Some((256, 3))));
        assert!(!batch.matches(11, Some((0, 3))));
        assert!(!batch.matches(11, Some((256, 4))));
        assert!(!batch.matches(11, None));
    }

    #[tokio::test]
    async fn a_config_batch_tracks_the_current_pack_and_negotiated_compression()
    -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let server = test_support::server(&directory).await?;
        let registry = &server.datapack_manager;
        registry
            .register_dynamic_registry_entry(
                "minecraft:worldgen/biome",
                "test:join".into(),
                Box::new([10, 0]),
                u32::MAX,
            )
            .map_err(|e| format!("{e:?}"))?;
        let first = server.registry_frames(None).ok_or("Missing config")?;
        assert!(first.windows(9).any(|s| s == b"test:join"));
        for mode in [None, Some((256, 1)), Some((256, 9)), Some((0, 9))] {
            let frames = server.registry_frames(mode).ok_or("Missing batch")?;
            let mut wire = frames.as_ref();
            let mut decoder = TCPNetworkDecoder::new(&mut wire);
            if let Some((threshold, _)) = mode {
                decoder.set_compression(threshold);
            }
            let (synced, tags) = server.synced_registries_and_tags();
            for reg in synced {
                let packet = decoder.get_raw_packet().await?;
                assert_eq!(packet.id, CRegistryData::to_id(CURRENT_MC_VERSION));
                let mut body = packet.payload.as_ref();
                assert_eq!(body.get_str()?.as_ref(), reg.registry_id.as_str());
                assert_eq!(body.get_var_int()?.0 as usize, reg.registry_entries.len());
                for entry in reg.registry_entries {
                    assert_eq!(body.get_str()?.as_ref(), entry.entry_id.as_str());
                    assert_eq!(body.get_bool()?, entry.data.is_some());
                    if let Some(mut data) = entry.data.as_deref() {
                        // Rebuilt test instances can have different NBT key orders.
                        if reg.registry_id == "minecraft:test_instance" {
                            assert_eq!(
                                body.get_nbt(&CURRENT_MC_VERSION)?,
                                data.get_nbt(&CURRENT_MC_VERSION)?
                            );
                            assert!(data.is_empty());
                        } else {
                            body = body
                                .strip_prefix(data)
                                .ok_or_else(|| format!("Wrong data for {}", entry.entry_id))?;
                        }
                    }
                }
                assert!(body.is_empty());
            }
            let packet = decoder.get_raw_packet().await?;
            let expected = JavaClient::encode_packet(&CUpdateTags::new(&tags))?;
            let mut expected = expected.as_ref();
            assert_eq!(packet.id, expected.get_var_int()?.0);
            assert!(packet.payload == expected);
            assert!(wire.is_empty());
        }
        let previous = server
            .registry_frames(Some((0, 9)))
            .ok_or("Missing prior config")?;
        server.reload_datapacks(&server);
        let fresh = server
            .registry_frames(Some((0, 9)))
            .ok_or("Missing new config")?;
        assert_ne!(previous.as_ptr(), fresh.as_ptr());
        server.shutdown().await;
        Ok(())
    }
}
