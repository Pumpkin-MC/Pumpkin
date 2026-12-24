//! The recipes of the Java datapack in the Bedrock format. The server only crafts what Java
//! allows, so Bedrock clients must not see the differing recipes of their own game.

use crate::bedrock_item_names::ItemNames;
use crate::bedrock_recipe::{
    IngredientJson, OutputItemJson, ShapedRecipeJson, ShapelessRecipeJson, default_count,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

const VANILLA_DATA: &str = "../../assets/datapack/data/minecraft";

/// Java item tags Bedrock knows under these names. Other tags become one recipe per item.
const NATIVE_TAGS: &[(&str, &str)] = &[
    ("coals", "minecraft:coals"),
    ("eggs", "minecraft:egg"),
    ("logs", "minecraft:logs"),
    ("metal_nuggets", "minecraft:metal_nuggets"),
    ("mushrooms", "minecraft:mushrooms_for_stew"),
    ("planks", "minecraft:planks"),
    ("soul_fire_base_blocks", "minecraft:soul_fire_base_blocks"),
    (
        "stone_crafting_materials",
        "minecraft:stone_crafting_materials",
    ),
    ("stone_tool_materials", "minecraft:stone_tool_materials"),
    ("wooden_slabs", "minecraft:wooden_slabs"),
    ("wool", "minecraft:wool"),
];

/// The aux value that matches every variant of an item.
const ANY_AUX: i32 = 32767;

#[derive(Deserialize)]
struct ResultJson {
    id: String,
    #[serde(default = "default_count")]
    count: u16,
    // The client only shows the result, the server adds the components when it crafts.
    #[serde(rename = "components")]
    _components: Option<Value>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum RecipeJson {
    #[serde(rename = "minecraft:crafting_shaped")]
    Shaped {
        key: BTreeMap<String, Value>,
        pattern: Vec<String>,
        result: ResultJson,
    },
    #[serde(rename = "minecraft:crafting_shapeless")]
    Shapeless {
        ingredients: Vec<Value>,
        result: ResultJson,
    },
    #[serde(rename = "minecraft:crafting_transmute")]
    Transmute {
        input: Value,
        material: Value,
        result: Value,
    },
    #[serde(rename = "minecraft:stonecutting")]
    Stonecutting {
        ingredient: Value,
        result: ResultJson,
    },
    /// Cooking and smithing have own lists, and special recipes are known by the client.
    #[serde(other)]
    Other,
}

#[derive(Default)]
pub struct JavaRecipes {
    pub shaped: Vec<ShapedRecipeJson>,
    pub shapeless: Vec<ShapelessRecipeJson>,
    /// Recipes whose result keeps the data of the input, such as a dyed shulker box.
    pub user_data_shapeless: Vec<ShapelessRecipeJson>,
}

fn read_data_json<T: DeserializeOwned>(path: &Path) -> T {
    let json = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("Failed to read {}: {error}", path.display()));
    serde_json::from_str(&json)
        .unwrap_or_else(|error| panic!("Failed to parse {}: {error}", path.display()))
}

/// Reads every recipe below `dir`, sorted by its path without the extension.
fn read_recipes(dir: &Path, prefix: &str, recipes: &mut BTreeMap<String, RecipeJson>) {
    let entries = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("Failed to list {}: {error}", dir.display()));
    for entry in entries {
        let path = entry.expect("Failed to list the Java recipes").path();
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .expect("Invalid recipe file name");
        let name = format!("{prefix}{name}");
        if path.is_dir() {
            read_recipes(&path, &format!("{name}/"), recipes);
        } else {
            recipes.insert(name, read_data_json(&path));
        }
    }
}

impl JavaRecipes {
    pub fn load() -> Self {
        let names = ItemNames::load();
        let mut java = BTreeMap::new();
        read_recipes(Path::new(&format!("{VANILLA_DATA}/recipe")), "", &mut java);
        let mut recipes = Self::default();
        for (name, recipe) in java {
            let name = format!("minecraft:{name}");
            match recipe {
                RecipeJson::Shaped {
                    key,
                    pattern,
                    result,
                } => recipes.add_shaped(&names, &name, &key, &pattern, &result),
                RecipeJson::Shapeless {
                    ingredients,
                    result,
                } => recipes.shapeless.extend(shapeless(
                    &names,
                    &name,
                    &ingredients,
                    &result,
                    "crafting_table",
                )),
                RecipeJson::Transmute {
                    input,
                    material,
                    result,
                } => {
                    // Cloning a map has no fixed result, the client knows that recipe itself.
                    if result.get("id").is_none() {
                        continue;
                    }
                    let result: ResultJson = serde_json::from_value(result)
                        .unwrap_or_else(|error| panic!("Invalid result of {name}: {error}"));
                    let output = output(&names, &result);
                    let variants =
                        shapeless(&names, &name, &[input, material], &result, "crafting_table");
                    // Java does not dye an item in the color it already has.
                    recipes
                        .user_data_shapeless
                        .extend(variants.into_iter().filter(|recipe| {
                            !recipe.input.iter().any(|input| {
                                matches!(input, IngredientJson::Default { id, .. } if *id == output.id)
                            })
                        }));
                }
                RecipeJson::Stonecutting { ingredient, result } => {
                    recipes.shapeless.extend(shapeless(
                        &names,
                        &name,
                        &[ingredient],
                        &result,
                        "stonecutter",
                    ));
                }
                RecipeJson::Other => {}
            }
        }
        recipes
    }

    fn add_shaped(
        &mut self,
        names: &ItemNames,
        name: &str,
        key: &BTreeMap<String, Value>,
        pattern: &[String],
        result: &ResultJson,
    ) {
        let options: Vec<_> = key.values().map(|value| options(names, value)).collect();
        for (index, choice) in combinations(&options).into_iter().enumerate() {
            self.shaped.push(ShapedRecipeJson {
                _recipe_type: 1,
                id: variant_id(name, index),
                input: key.keys().cloned().zip(choice).collect(),
                output: vec![output(names, result)],
                shape: pattern.to_vec(),
                block: "crafting_table".to_owned(),
                priority: 0,
                assume_symmetry: true,
                unlock_context: None,
            });
        }
    }
}

fn shapeless(
    names: &ItemNames,
    name: &str,
    ingredients: &[Value],
    result: &ResultJson,
    block: &str,
) -> Vec<ShapelessRecipeJson> {
    let options: Vec<_> = ingredients
        .iter()
        .map(|value| options(names, value))
        .collect();
    let mut seen = HashSet::new();
    combinations(&options)
        .into_iter()
        .filter(|choice| {
            let mut sorted: Vec<_> = choice.iter().map(|item| format!("{item:?}")).collect();
            sorted.sort();
            seen.insert(sorted)
        })
        .enumerate()
        .map(|(index, input)| ShapelessRecipeJson {
            _recipe_type: 0,
            id: variant_id(name, index),
            input,
            output: vec![output(names, result)],
            block: block.to_owned(),
            priority: 0,
            unlock_context: None,
        })
        .collect()
}

fn variant_id(name: &str, index: usize) -> String {
    if index == 0 {
        name.to_owned()
    } else {
        format!("{name}_{index}")
    }
}

fn output(names: &ItemNames, result: &ResultJson) -> OutputItemJson {
    let item = names.get_known(&result.id);
    OutputItemJson {
        legacy_id: item.id,
        id: item.identifier,
        count: result.count,
        damage: item.data,
        nbt_b64: None,
    }
}

/// The Bedrock ingredients that together accept what one Java ingredient accepts.
fn options(names: &ItemNames, ingredient: &Value) -> Vec<IngredientJson> {
    let mut options = Vec::new();
    collect_options(names, ingredient, &mut options);
    assert!(!options.is_empty(), "Empty recipe ingredient {ingredient}");
    options
}

fn collect_options(names: &ItemNames, ingredient: &Value, options: &mut Vec<IngredientJson>) {
    let option = match ingredient {
        Value::Array(values) => {
            for value in values {
                collect_options(names, value, options);
            }
            return;
        }
        Value::String(name) => {
            if let Some(tag) = name.strip_prefix("#minecraft:") {
                if let Some((_, native)) = NATIVE_TAGS.iter().find(|(java, _)| *java == tag) {
                    IngredientJson::ItemTag {
                        count: 1,
                        item_tag: (*native).to_owned(),
                    }
                } else {
                    let tag: Value =
                        read_data_json(Path::new(&format!("{VANILLA_DATA}/tags/item/{tag}.json")));
                    collect_options(names, &tag["values"], options);
                    return;
                }
            } else {
                let item = names.get_known(name);
                IngredientJson::Default {
                    count: 1,
                    id: item.identifier,
                    _item_id: item.id,
                    aux_value: if item.shares_identifier {
                        item.data.cast_signed()
                    } else {
                        ANY_AUX
                    },
                }
            }
        }
        other => panic!("Unsupported recipe ingredient {other}"),
    };
    if !options.contains(&option) {
        options.push(option);
    }
}

fn combinations(options: &[Vec<IngredientJson>]) -> Vec<Vec<IngredientJson>> {
    options.iter().fold(vec![Vec::new()], |rows, options| {
        rows.iter()
            .flat_map(|row| {
                options.iter().map(move |option| {
                    let mut row = row.clone();
                    row.push(option.clone());
                    row
                })
            })
            .collect()
    })
}
