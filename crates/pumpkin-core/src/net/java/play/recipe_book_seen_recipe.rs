#[allow(clippy::wildcard_imports)]
use super::*;
use pumpkin_protocol::java::client::play::display_recipe_keys;

impl JavaClient {
    pub fn handle_recipe_book_seen_recipe(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
        packet: &SRecipeBookSeenRecipe,
    ) {
        let event = crate::plugin::api::events::player::player_recipe_discover::PlayerRecipeDiscoverEvent::new(
            player.clone(),
            format!("display_{}", packet.recipe_display_id.0),
        );
        server.plugin_manager.fire_blocking(server, event);
        if let Ok(display_id) = usize::try_from(packet.recipe_display_id.0) {
            let dynamic_recipes = server.recipe_manager.get_dynamic_recipes_internal();
            if let Some(Some(recipe)) = display_recipe_keys(&dynamic_recipes).nth(display_id) {
                player.remove_recipe_highlight(recipe);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::datapack::resource_snapshot::ResourceSnapshot;
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::java::client::play::display_recipe_keys;
    use pumpkin_util::identifier::Identifier;

    #[tokio::test]
    async fn seen_recipe_clears_the_matching_highlight() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "SeenRecipe")?;
        let mut resources = ResourceSnapshot::default();
        resources.insert_runtime_entry("minecraft:recipe", Identifier::vanilla_static("stick"));
        let resources = Arc::new(resources);
        assert_eq!(
            player.award_recipes_in_snapshot(
                std::iter::once(Identifier::vanilla_static("stick")),
                &resources,
            ),
            1
        );
        assert!(player.recipe_book_highlights().contains("minecraft:stick"));

        let dynamic_recipes = server.recipe_manager.get_dynamic_recipes_internal();
        let display_id = display_recipe_keys(&dynamic_recipes)
            .position(|key| key == Some("minecraft:stick"))
            .ok_or("Missing stick recipe display")?;
        let packet = SRecipeBookSeenRecipe {
            recipe_display_id: VarInt(i32::try_from(display_id)?),
        };
        player
            .client
            .java()
            .ok_or("Missing Java client")?
            .handle_recipe_book_seen_recipe(&server, &player, &packet);

        assert!(!player.recipe_book_highlights().contains("minecraft:stick"));
        server.stop();
        server.shutdown().await;
        Ok(())
    }
}
