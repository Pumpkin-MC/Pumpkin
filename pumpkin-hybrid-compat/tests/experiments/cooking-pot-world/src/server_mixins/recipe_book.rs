//! The recipe book of the clients before 1.21.2: they name a recipe where later ones number it,
//! and get in one packet what later ones get in three. Who knows which recipe is the engine's,
//! which asks here for the mods' own ones.

use super::{living, loaded_mods, menus};
use pumpkin_core::{
    entity::player::{Player, recipe_book::{RECIPE_BOOK_HOOK, RecipeBookHook}},
    server::Server,
};
use pumpkin_data::recipes::{CookingRecipeType, RECIPES_COOKING};
use pumpkin_inventory::crafting::recipe_provider::RecipeProvider;
use pumpkin_java_multiversion::legacy::ids::serverbound::play;
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::client::play::{dynamic_recipe_book_entries, recipe_book_crafting_count, recipe_book_vanilla_crafting_entries},
    ser::{NetworkReadExt, NetworkReadSliceExt, NetworkWriteExt},
};
use pumpkin_util::version::JavaMinecraftVersion;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};
use uuid::Uuid;

const VERSION: JavaMinecraftVersion = JavaMinecraftVersion::V_1_21;

/// Whether each of a player's books is open and shows only what can be made, which the client
/// takes from the server with every recipe it learns.
// shortcut: closed again after a restart; save them with the player when that is missed.
static SETTINGS: Mutex<Option<HashMap<Uuid, Vec<[bool; 2]>>>> = Mutex::new(None);

pub(super) fn install() {
    let _ = RECIPE_BOOK_HOOK.set(RecipeBookHook { recipes: menus::recipe_ids, changed, reloaded: super::recipe_sync::send });
}

/// How many books the client has: a mod adds its own to `RecipeBookType`.
// shortcut: Cobblemon's by name; count the mixins of `RecipeBookType` when another mod has one.
fn books() -> usize {
    4 + usize::from(loaded_mods().contains("cobblemon"))
}

/// `ClientboundRecipePacket`: 0 all that are known, 1 more, 2 fewer.
fn tell(player: &Player, state: i32, recipes: &[&str], highlighted: &[&str]) -> Option<()> {
    if player.client.java()?.version.load() != VERSION {
        return None;
    }
    let mut out = Vec::new();
    out.write_var_int(&VarInt(state)).ok()?;
    let settings = SETTINGS.lock().unwrap_or_else(PoisonError::into_inner);
    let of = settings.as_ref().and_then(|all| all.get(&player.gameprofile.id));
    for book in 0..books() {
        for set in of.and_then(|of| of.get(book)).copied().unwrap_or_default() {
            out.write_bool(set).ok()?;
        }
    }
    drop(settings);
    for list in [Some(recipes), (state == 0).then_some(highlighted)].into_iter().flatten() {
        out.write_var_int(&VarInt(i32::try_from(list.len()).ok()?)).ok()?;
        for recipe in list {
            out.write_string(&named(recipe)).ok()?;
        }
    }
    living::send_raw(player, "recipe", &out)
}

fn named(recipe: &str) -> String {
    if recipe.contains(':') { recipe.to_owned() } else { format!("minecraft:{recipe}") }
}

/// The book of a player who joins, of the recipes the client was told of.
pub(super) fn send<'a>(player: &Player, recipes: impl Iterator<Item = &'a str>) {
    let known: HashMap<String, bool> =
        player.known_recipes().into_iter().map(|(recipe, new)| (named(&recipe), new)).collect();
    // As the engine's own clients, which know vanilla's from the start.
    let recipes: Vec<&str> =
        recipes.filter(|recipe| recipe.starts_with("minecraft:") || known.contains_key(*recipe)).collect();
    let new: Vec<&str> = recipes.iter().copied().filter(|recipe| known.get(*recipe) == Some(&true)).collect();
    let _ = tell(player, 0, &recipes, &new);
}

fn changed(player: &Player, recipes: &[&str], given: bool) {
    let _ = tell(player, if given { 1 } else { 2 }, recipes, &[]);
}

/// The number the engine's `place_recipe` has for a recipe.
fn display_id(server: &Server, recipe: &str) -> Option<usize> {
    let same = |id: &str| id.strip_prefix("minecraft:").unwrap_or(id) == recipe.strip_prefix("minecraft:").unwrap_or(recipe);
    let catalog = server.recipe_manager.recipe_catalog();
    dynamic_recipe_book_entries(catalog.dynamic_recipes())
        .find(|(_, one)| one.recipe_id().is_some_and(same))
        .map(|(id, _)| id)
        .or_else(|| recipe_book_vanilla_crafting_entries().position(|(_, id, _)| same(id)))
        .or_else(|| {
            let cooked = RECIPES_COOKING.iter().position(|one| match one {
                CookingRecipeType::Blasting(one)
                | CookingRecipeType::Smelting(one)
                | CookingRecipeType::Smoking(one)
                | CookingRecipeType::CampfireCooking(one) => same(one.recipe_id),
            })?;
            Some(recipe_book_crafting_count() + cooked)
        })
}

/// A packet about the book: `None` when it is not one, `Some(None)` when it is dealt with and
/// `Some(Some(body))` as the engine's own `place_recipe`.
pub(crate) fn received(
    server: &Server,
    player: &Arc<Player>,
    (id, mut payload): (i32, &[u8]),
    version: JavaMinecraftVersion,
) -> Option<Option<Vec<u8>>> {
    if version != VERSION {
        return None;
    }
    let read = &mut payload;
    if id == play::RECIPE_BOOK_CHANGE_SETTINGS.to_id(version) {
        let book = usize::try_from(read.get_var_int().ok()?.0).ok().filter(|book| *book < books())?;
        let set = [read.get_bool().ok()?, read.get_bool().ok()?];
        let mut settings = SETTINGS.lock().unwrap_or_else(PoisonError::into_inner);
        let of = settings.get_or_insert_default().entry(player.gameprofile.id).or_default();
        of.resize(books(), [false; 2]);
        of[book] = set;
        // The engine tells the plugins.
        return None;
    }
    if id == play::RECIPE_BOOK_SEEN_RECIPE.to_id(version) {
        if let Ok(recipe) = read.get_str_borrowed() {
            player.recipe_seen(recipe);
        }
        return Some(None);
    }
    if id != play::PLACE_RECIPE.to_id(version) {
        return None;
    }
    Some(place(server, player, read))
}

fn place(server: &Server, player: &Arc<Player>, read: &mut &[u8]) -> Option<Vec<u8>> {
    let window = i32::from(read.get_u8().ok()?);
    let recipe = read.get_str_borrowed().ok()?.to_owned();
    let all = read.get_bool().ok()?;
    let known = recipe.starts_with("minecraft:") || player.known_recipes().iter().any(|(one, _)| named(one) == recipe);
    if !known || menus::place_recipe(player, window, &recipe, all) {
        return None;
    }
    let mut out = Vec::new();
    out.write_var_int(&VarInt(window)).ok()?;
    out.write_var_int(&VarInt(i32::try_from(display_id(server, &recipe)?).ok()?)).ok()?;
    out.write_bool(all).ok()?;
    Some(out)
}
