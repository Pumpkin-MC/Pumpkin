use pumpkin_core::data::datapack::{
    DatapackEnablePosition, DatapackInfo as CoreInfo, DatapackManager as CoreManager,
};
use pumpkin_core::server::Server;
use pumpkin_macros::api;
use ref_cast::RefCast;
use std::sync::Arc;

pub const API_SINCE: &str = "0.1.0";

/// Information about a discovered or loaded datapack.
#[api]
pub struct DatapackInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub pack_format: u32,
    pub is_enabled: bool,
    pub recipe_count: u32,
    pub function_count: u32,
}

impl From<CoreInfo> for DatapackInfo {
    fn from(info: CoreInfo) -> Self {
        Self {
            id: info.id,
            name: info.name,
            description: info.description,
            pack_format: info.pack_format,
            is_enabled: info.is_enabled,
            recipe_count: info.recipe_count as u32,
            function_count: info.function_count as u32,
        }
    }
}

/// Position options for enabling a datapack relative to other packs.
#[api(structural)]
pub type EnablePosition = DatapackEnablePosition;

fn pack_infos(packs: Vec<CoreInfo>) -> Vec<DatapackInfo> {
    packs.into_iter().map(DatapackInfo::from).collect()
}

/// Global manager for inspecting and controlling server datapacks.
#[repr(transparent)]
#[derive(RefCast)]
pub struct DatapackManager(pub Arc<Server>);

impl<'a> From<&'a Arc<Server>> for &'a DatapackManager {
    fn from(server: &'a Arc<Server>) -> Self {
        DatapackManager::ref_cast(server)
    }
}

#[api(resource = "datapack-manager", mapped)]
impl DatapackManager {
    /// Returns all known datapacks (both enabled and available/disabled).
    #[must_use]
    pub fn list_all_packs(&self) -> Vec<DatapackInfo> {
        pack_infos(CoreManager::list_all_packs(&self.0))
    }

    /// Returns only currently enabled datapacks.
    #[must_use]
    pub fn list_enabled_packs(&self) -> Vec<DatapackInfo> {
        pack_infos(CoreManager::list_enabled_packs(&self.0))
    }

    /// Returns available (disabled) datapacks.
    #[must_use]
    pub fn list_available_packs(&self) -> Vec<DatapackInfo> {
        pack_infos(CoreManager::list_available_packs(&self.0))
    }

    /// Retrieves details about a specific datapack by name or ID.
    #[must_use]
    pub fn get_pack(&self, name: &str) -> Option<DatapackInfo> {
        CoreManager::get_pack_info(&self.0, name).map(DatapackInfo::from)
    }

    /// Checks if a datapack is currently enabled.
    #[must_use]
    pub fn is_enabled(&self, name: &str) -> bool {
        CoreManager::is_pack_enabled(&self.0, name)
    }

    /// Enables a datapack with a specific priority position.
    #[api(blocking)]
    pub fn enable_pack(&self, name: &str, position: EnablePosition) -> Result<(), String> {
        CoreManager::enable_pack(&self.0, name, position)
    }

    /// Disables an enabled datapack.
    #[api(blocking)]
    pub fn disable_pack(&self, name: &str) -> Result<(), String> {
        CoreManager::disable_pack(&self.0, name)
    }

    /// Reloads all enabled datapacks, recipes, and function tags,
    /// synchronizes recipes with online players, and triggers `#minecraft:load`.
    #[api(blocking)]
    pub fn reload(&self) -> Result<(), String> {
        CoreManager::reload(&self.0)
    }

    /// Executes a datapack function or function tag (e.g. "namespace:fn" or "#namespace:tag").
    /// Returns the number of commands executed.
    #[api(blocking)]
    pub fn execute_function(&self, name: &str) -> Result<u32, String> {
        CoreManager::execute_function_from_console(&self.0, name).map(|count| count as u32)
    }
}
