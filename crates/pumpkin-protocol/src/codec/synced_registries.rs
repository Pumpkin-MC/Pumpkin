use std::sync::{Arc, LazyLock};

use arc_swap::{ArcSwap, Guard};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::registry::Registry;
use rustc_hash::FxHashMap;

macro_rules! holder_registries {
    ($($name:ident => $id:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum HolderRegistry {
            $($name,)+
        }

        impl HolderRegistry {
            const COUNT: usize = [$(stringify!($name),)+].len();
            const ALL: [Self; Self::COUNT] = [$(Self::$name,)+];

            #[must_use]
            pub const fn registry_id(self) -> &'static str {
                match self {
                    $(Self::$name => $id,)+
                }
            }

            const fn index(self) -> usize {
                self as usize
            }
        }
    };
}

holder_registries! {
    BannerPattern => "minecraft:banner_pattern",
    PaintingVariant => "minecraft:painting_variant",
    WolfVariant => "minecraft:wolf_variant",
    WolfSoundVariant => "minecraft:wolf_sound_variant",
    PigVariant => "minecraft:pig_variant",
    PigSoundVariant => "minecraft:pig_sound_variant",
    CowVariant => "minecraft:cow_variant",
    CowSoundVariant => "minecraft:cow_sound_variant",
    ChickenVariant => "minecraft:chicken_variant",
    ChickenSoundVariant => "minecraft:chicken_sound_variant",
    ZombieNautilusVariant => "minecraft:zombie_nautilus_variant",
    FrogVariant => "minecraft:frog_variant",
    CatVariant => "minecraft:cat_variant",
    CatSoundVariant => "minecraft:cat_sound_variant",
    JukeboxSong => "minecraft:jukebox_song",
    Instrument => "minecraft:instrument",
    TrimMaterial => "minecraft:trim_material",
    TrimPattern => "minecraft:trim_pattern",
    Enchantment => "minecraft:enchantment",
    DamageType => "minecraft:damage_type",
    DecoratedPotPattern => "minecraft:decorated_pot_pattern",
}

#[derive(Debug, Default)]
struct SyncedRegistry {
    keys: Box<[Box<str>]>,
    ids: FxHashMap<Box<str>, i32>,
}

impl SyncedRegistry {
    fn new(registry: &Registry) -> Self {
        let keys: Box<[Box<str>]> = registry
            .registry_entries
            .iter()
            .map(|entry| Box::from(entry.entry_id.as_str()))
            .collect();
        let mut ids = FxHashMap::with_capacity_and_hasher(
            keys.len().saturating_mul(2),
            rustc_hash::FxBuildHasher,
        );
        for (key, id) in keys.iter().zip(0i32..) {
            ids.insert(key.clone(), id);
            if let Some(path) = key.strip_prefix("minecraft:") {
                ids.insert(Box::from(path), id);
            }
        }
        Self { keys, ids }
    }
}

#[derive(Debug, Default)]
pub struct SyncedRegistries {
    registries: [SyncedRegistry; HolderRegistry::ALL.len()],
}

static VANILLA: LazyLock<Arc<SyncedRegistries>> = LazyLock::new(|| {
    Arc::new(SyncedRegistries::new(&Registry::get_synced(
        CURRENT_MC_VERSION,
    )))
});

static SERVER: LazyLock<ArcSwap<SyncedRegistries>> =
    LazyLock::new(|| ArcSwap::new(SyncedRegistries::vanilla()));

impl SyncedRegistries {
    #[must_use]
    pub fn new(registries: &[Registry]) -> Self {
        let mut by_id =
            FxHashMap::with_capacity_and_hasher(registries.len(), rustc_hash::FxBuildHasher);
        for registry in registries {
            by_id.insert(registry.registry_id.as_str(), registry);
        }
        let registries = HolderRegistry::ALL.map(|holder_registry| {
            by_id
                .get(holder_registry.registry_id())
                .map(|registry| SyncedRegistry::new(registry))
                .unwrap_or_default()
        });
        Self { registries }
    }

    #[must_use]
    pub fn vanilla() -> Arc<Self> {
        VANILLA.clone()
    }

    #[must_use]
    pub fn server() -> Guard<Arc<Self>> {
        SERVER.load()
    }

    pub fn set_server(registries: Arc<Self>) {
        SERVER.store(registries);
    }

    #[must_use]
    pub fn entry_key(&self, registry: HolderRegistry, id: i32) -> Option<&str> {
        self.registries[registry.index()]
            .keys
            .get(usize::try_from(id).ok()?)
            .map(AsRef::as_ref)
    }

    #[must_use]
    pub fn entry_id(&self, registry: HolderRegistry, key: &str) -> Option<i32> {
        self.registries[registry.index()].ids.get(key).copied()
    }
}
