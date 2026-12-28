#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    /// Handles the client notifying the server that the player viewed a highlighted recipe
    /// in the recipe book (clears the "new" highlight; actual discovery fires
    /// `PlayerRecipeDiscoverEvent` in `Player::discover_recipe` / `Player::discover_recipes`).
    pub const fn handle_recipe_book_seen_recipe(
        &self,
        _server: &Arc<Server>,
        _player: &Arc<Player>,
        _packet: &SRecipeBookSeenRecipe,
    ) {
    }
}
