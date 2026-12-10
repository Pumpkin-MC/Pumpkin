use pumpkin_plugin_api::{Context, ItemStack, PlayerCooldownExt, PlayerEnderChestExt, Result};

pub(crate) async fn exercise(context: &Context) -> Result<()> {
    let player = context
        .get_server()
        .get_player_by_name("fixture")
        .ok_or("missing fixture player")?;
    assert_eq!(player.get_cooldown_ticks("diamond"), Some(12));
    player
        .set_all_ender_chest_items([Some(ItemStack::new("minecraft:diamond", 2))])
        .await;
    player.set_all_ender_chest_items([]).await;
    player
        .set_all_ender_chest_items(std::iter::repeat_with(|| None).take(30))
        .await;
    Ok(())
}
