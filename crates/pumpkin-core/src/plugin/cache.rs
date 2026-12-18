use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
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
            file.flush().await?;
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
    use super::PermissionCacheEntry;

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
}
