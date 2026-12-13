use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use tokio::{
    fs::{self, OpenOptions},
    io::AsyncWriteExt,
};

/// The operator's decisions for one plugin, kept per permission.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct PermissionCacheEntry {
    pub granted: Vec<String>,
    pub denied: Vec<String>,
    /// False when the operator refused to load the plugin at all.
    pub load: bool,
    /// Sockets were limited to loopback when these grants were given.
    #[serde(default)]
    pub loopback_restricted: bool,
}

impl PermissionCacheEntry {
    #[must_use]
    pub fn decided(&self, permission: &str) -> bool {
        self.granted
            .iter()
            .chain(&self.denied)
            .any(|p| p == permission)
    }

    #[must_use]
    pub fn is_granted(&self, permission: &str) -> bool {
        self.granted.iter().any(|p| p == permission)
    }

    #[must_use]
    pub fn path(directory: &Path, hash: &str) -> PathBuf {
        directory.join(format!("{hash}.json"))
    }

    pub async fn load(path: &Path) -> std::io::Result<Option<Self>> {
        let data = match fs::read_to_string(path).await {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        serde_json::from_str(&data)
            .map(Some)
            .map_err(std::io::Error::other)
    }

    pub async fn save(&self, path: &Path) -> std::io::Result<()> {
        static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "cache path has no parent")
        })?;
        fs::create_dir_all(parent).await?;

        let file_name = path.file_name().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "cache path has no file name",
            )
        })?;
        let temp_path = parent.join(format!(
            ".{}.{}.{}.tmp",
            file_name.to_string_lossy(),
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));

        let result = async {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .await?;
            file.write_all(&data).await?;
            file.sync_all().await?;
            drop(file);
            fs::rename(&temp_path, path).await
        }
        .await;

        if result.is_err() {
            let _ = fs::remove_file(temp_path).await;
        }
        result
    }
}

#[derive(Deserialize)]
struct LegacyPermissionCache {
    entries: HashMap<String, PermissionCacheEntry>,
}

pub async fn migrate_legacy_cache(legacy_path: &Path, directory: &Path) -> std::io::Result<()> {
    static MIGRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _guard = MIGRATION_LOCK.lock().await;

    let data = match fs::read_to_string(legacy_path).await {
        Ok(data) => data,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let legacy: LegacyPermissionCache =
        serde_json::from_str(&data).map_err(std::io::Error::other)?;

    for (hash, entry) in legacy.entries {
        if hash.len() != 64
            || !hash
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "permission cache contains an invalid plugin hash",
            ));
        }

        let path = PermissionCacheEntry::path(directory, &hash);
        if !fs::try_exists(&path).await? {
            entry.save(&path).await?;
        }
    }

    fs::remove_file(legacy_path).await
}

pub async fn calculate_hash(path: &Path) -> tokio::io::Result<String> {
    let bytes = fs::read(path).await?;
    Ok(calculate_hash_for_bytes(&bytes))
}

#[must_use]
pub fn calculate_hash_for_bytes(bytes: &[u8]) -> String {
    use std::fmt::Write;

    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let result = hasher.finalize();
    result.iter().fold(String::new(), |mut output, b| {
        let _ = write!(output, "{b:02x}");
        output
    })
}

#[cfg(test)]
mod tests {
    use super::{PermissionCacheEntry, migrate_legacy_cache};

    #[tokio::test]
    async fn permission_entries_are_saved_independently() -> Result<(), Box<dyn std::error::Error>>
    {
        let directory = tempfile::tempdir()?;
        let first = PermissionCacheEntry {
            granted: vec!["fs.read.data".to_string()],
            ..Default::default()
        };
        let second = PermissionCacheEntry {
            granted: vec!["network.outbound".to_string()],
            ..Default::default()
        };
        let first_path = PermissionCacheEntry::path(directory.path(), "first");
        let second_path = PermissionCacheEntry::path(directory.path(), "second");

        first.save(&first_path).await?;
        second.save(&second_path).await?;

        assert_eq!(
            PermissionCacheEntry::load(&first_path)
                .await?
                .ok_or_else(|| std::io::Error::other("first permission cache is missing"))?
                .granted,
            first.granted
        );
        assert_eq!(
            PermissionCacheEntry::load(&second_path)
                .await?
                .ok_or_else(|| std::io::Error::other("second permission cache is missing"))?
                .granted,
            second.granted
        );
        Ok(())
    }

    #[tokio::test]
    async fn legacy_cache_is_migrated_to_plugin_files() -> Result<(), Box<dyn std::error::Error>> {
        let directory = tempfile::tempdir()?;
        let legacy_path = directory.path().join("permission_cache.json");
        let cache_dir = directory.path().join("permission_cache");
        let hash = "a".repeat(64);
        let legacy = serde_json::json!({
            "entries": {
                hash.clone(): {
                    "granted": ["fs.read.data"],
                    "denied": [],
                    "load": true
                }
            }
        });
        tokio::fs::write(&legacy_path, serde_json::to_vec(&legacy)?).await?;

        migrate_legacy_cache(&legacy_path, &cache_dir).await?;

        assert!(!legacy_path.exists());
        let migrated_path = PermissionCacheEntry::path(&cache_dir, &hash);
        assert_eq!(
            PermissionCacheEntry::load(&migrated_path)
                .await?
                .ok_or_else(|| std::io::Error::other("migrated permission cache is missing"))?
                .granted,
            vec!["fs.read.data"]
        );
        Ok(())
    }
}
