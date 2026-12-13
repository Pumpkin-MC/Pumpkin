use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use tokio::fs;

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
}

#[derive(Serialize, Deserialize, Debug, Default)]
pub struct PermissionCache {
    /// Keyed by the hex hash of the plugin file. A name is chosen by the plugin itself, so it
    /// can't identify what the operator approved.
    pub entries: HashMap<String, PermissionCacheEntry>,
}

impl PermissionCache {
    pub async fn load(path: &Path) -> Self {
        fs::read_to_string(path).await.map_or_else(
            |_| Self::default(),
            |data| serde_json::from_str(&data).unwrap_or_default(),
        )
    }

    pub async fn save(&self, path: &Path) -> tokio::io::Result<()> {
        let data = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        fs::write(path, data).await
    }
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
