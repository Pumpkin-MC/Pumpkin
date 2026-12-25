pub mod abstract_fish;
pub mod abstract_golem;
pub mod abstract_horse;
pub mod abstract_schooling_fish;
pub mod ageable_water_creature;
pub mod allay;
pub mod animal;
pub mod armadillo;
pub mod axolotl;
pub mod bee;
pub mod camel;
pub mod cat;
pub mod chicken;
pub mod cod;
pub mod copper_golem;
pub mod cow;
pub mod dolphin;
pub mod donkey;
pub mod fox;
pub mod frog;
pub mod glow_squid;
pub mod goat;
pub mod happy_ghast;
pub mod horse;
pub mod iron_golem;
pub mod llama;
pub mod mooshroom;
pub mod mule;
pub mod nautilus;
pub mod ocelot;
pub mod panda;
pub mod parrot;
pub mod pig;
pub mod polar_bear;
pub mod pufferfish;
pub mod rabbit;
pub mod salmon;
pub mod sheep;
pub mod skeleton_horse;
pub mod sniffer;
pub mod snow_golem;
pub mod squid;
pub mod strider;
pub mod tadpole;
pub mod tamable;
pub mod trader_llama;
pub mod tropical_fish;
pub mod turtle;
pub mod villager;
pub mod wandering_trader;
pub mod water_animal;
pub mod wolf;
pub mod zombie_horse;
pub mod zombie_nautilus;

/// Shared living-mount checks from `AbstractMountInventoryMenu.stillValid`.
fn can_use_mount_inventory(player: &super::player::Player, mount: &dyn super::EntityBase) -> bool {
    mount.get_living_entity().is_some_and(|living| {
        !living.entity.is_removed()
            && !living.is_dead_or_dying()
            && std::sync::Arc::ptr_eq(&player.world(), &living.entity.world.load())
            && player.can_interact_with_entity(mount, 4.0)
    })
}
