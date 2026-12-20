use pumpkin_core::server::enchantment::{
    CustomEnchantmentEntry, EnchantmentManager as CoreEnchantmentManager,
};
use pumpkin_data::enchantment::Enchantment;
use pumpkin_macros::api;
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

// Registry cases are generated from the vanilla data by pumpkin-codegen.
#[api(mapped)]
pub type CustomEnchantment = CustomEnchantmentEntry;

/// Global manager for registering and querying custom enchantments.
#[repr(transparent)]
#[derive(ref_cast::RefCast)]
pub struct EnchantmentManager(pub Arc<CoreEnchantmentManager>);

#[api(resource = "enchantment-manager", mapped)]
impl EnchantmentManager {
    /// Registers a new custom enchantment with the server.
    pub async fn register_enchantment(&self, enchantment: CustomEnchantment) -> Result<(), String> {
        self.0.register(enchantment).await
    }

    /// Gets an enchantment definition by its ID.
    pub async fn get_enchantment(&self, id: String) -> Option<CustomEnchantment> {
        if let Some(entry) = self.0.get(&id).await {
            return Some(entry);
        }

        if let Some(vanilla) = find_vanilla_enchantment(&id) {
            #[expect(deprecated, reason = "The translation key comes from registry data")]
            let description = TextComponent::translate(vanilla.description, []);
            return Some(CustomEnchantment {
                id: vanilla.name.to_string(),
                description,
                max_level: vanilla.max_level.max(1) as u32,
                anvil_cost: vanilla.anvil_cost,
                supported_items: vanilla
                    .supported_items
                    .0
                    .first()
                    .copied()
                    .unwrap_or("")
                    .to_string(),
                weight: vanilla.weight.max(1) as u32,
                slots: vanilla.slots.to_vec(),
                exclusive_set: vanilla.exclusive_set.map_or_else(Vec::new, |tag| {
                    tag.0.iter().map(|s| (*s).to_string()).collect()
                }),
            });
        }

        None
    }

    /// Checks if an enchantment ID is registered.
    pub async fn has_enchantment(&self, id: String) -> bool {
        if self.0.has(&id).await {
            return true;
        }
        find_vanilla_enchantment(&id).is_some()
    }

    /// Returns all registered custom enchantment IDs.
    pub async fn get_all_enchantment_ids(&self) -> Vec<String> {
        let mut ids = self.0.get_all_ids().await;
        for enc in Enchantment::ALL {
            ids.push(enc.name.to_string());
        }
        ids
    }
}

#[must_use]
pub fn find_vanilla_enchantment(id: &str) -> Option<&'static Enchantment> {
    Enchantment::from_name(id).or_else(|| {
        id.strip_prefix("minecraft:")
            .and_then(Enchantment::from_name)
    })
}
