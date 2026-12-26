use super::{bytecode, execute};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[test]
fn warm_artifact_skips_compiler_input_and_revalidates_a_changed_jar() {
    let scratch = tempfile::tempdir().unwrap();
    let jar = scratch.path().join("mod.jar");
    let cache = scratch.path().join("cache");
    let calls = std::cell::Cell::new(0);
    let prepare = |expected: &[u8]| {
        super::prepare_cached(
            &jar,
            &cache,
            b"test-compile-only",
            super::compile_only(|file| {
                use std::io::Read;

                calls.set(calls.get() + 1);
                let mut bytes = Vec::new();
                file.read_to_end(&mut bytes)?;
                assert_eq!(&bytes, expected);
                Ok(bytes)
            }),
            |bytes, target| {
                assert_eq!(bytes, expected);
                Ok(super::native::new_module(target)?.finish().emit()?)
            },
            |path, _| super::native::load_library(path),
        )
        .unwrap()
    };
    fs::write(&jar, b"original").unwrap();
    let (library, module, hit) = prepare(b"original");
    drop(library);
    assert!(!hit);
    let (library, same_module, hit) = prepare(b"original");
    drop(library);
    assert!(hit && same_module == module);
    assert_eq!(calls.get(), 1);

    fs::write(&module, b"damaged").unwrap();
    let (library, _, hit) = prepare(b"original");
    drop(library);
    assert!(!hit);
    assert_eq!(calls.get(), 2);

    fs::write(&jar, b"changed!").unwrap();
    let (_, new_module, hit) = prepare(b"changed!");
    assert!(!hit);
    assert_ne!(module, new_module);
    assert_eq!(calls.get(), 3);
}

#[test]
fn warm_cache_loads_the_same_artifact_if_its_directory_alias_changes() {
    use std::os::unix::fs::symlink;

    let scratch = tempfile::tempdir().unwrap();
    let jar = scratch.path().join("mod.jar");
    let cache = scratch.path().join("original");
    let alias = scratch.path().join("alias");
    let other = scratch.path().join("other");
    fs::write(&jar, b"original").unwrap();
    fs::create_dir(&other).unwrap();
    symlink(&cache, &alias).unwrap();
    let (_, module, hit) = super::prepare_cached(
        &jar,
        &cache,
        b"test-cache-alias",
        |_, _| Ok(Vec::new()),
        |_, target| Ok(super::native::new_module(target)?.finish().emit()?),
        |_, _| Ok(()),
    )
    .unwrap();
    assert!(!hit);

    let (_, actual, hit) = super::prepare_cached(
        &jar,
        &alias,
        b"test-cache-alias",
        |_, hit| {
            assert!(hit);
            fs::remove_file(&alias)?;
            symlink(&other, &alias)?;
            Ok(Vec::new())
        },
        |_, _| panic!("a cache hit reached the compiler"),
        |path, _| super::native::load_library(path),
    )
    .unwrap();
    assert!(hit);
    assert_eq!(actual, module);
}

#[test]
fn cache_refuses_to_publish_if_the_original_input_changes_while_reading() {
    let scratch = tempfile::tempdir().unwrap();
    let jar = scratch.path().join("mod.jar");
    let cache = scratch.path().join("cache");
    fs::write(&jar, b"original").unwrap();
    let error = super::prepare_cached(
        &jar,
        &cache,
        b"test-mutating-input",
        |_, _| {
            fs::write(&jar, b"same-len")?;
            Ok(Vec::new())
        },
        |_, _| panic!("changed input reached the compiler"),
        |_, _| -> super::Result<()> { panic!("changed input reached the loader") },
    )
    .unwrap_err();
    assert!(error.to_string().contains("JAR cambió"));
    assert!(!cache.exists());
}

#[test]
#[ignore = "set PUMPKIN_AOT_FARMERS_JAR to Farmer's Delight Refabricated 26.3-3.6.30"]
fn farmers_recipes_preserve_original_inputs_and_defaults() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FARMERS_JAR").unwrap());
    let recipes = super::CookingRecipes::load(&jar).unwrap();
    assert_eq!(recipes.len(), 28);
    let in_tag = |tag: &str, item: &str| match tag {
        "minecraft:mushrooms" => {
            matches!(item, "minecraft:brown_mushroom" | "minecraft:red_mushroom")
        }
        "c:crops/rice" => item == "farmersdelight:rice",
        _ => false,
    };
    let rice = recipes.get("farmersdelight:cooking/cooked_rice").unwrap();
    assert_eq!(
        (
            rice.duration,
            rice.result.id.as_str(),
            rice.result.count,
            rice.experience
        ),
        (100, "farmersdelight:cooked_rice", 1, 0.35)
    );
    assert!(rice.matches(&["farmersdelight:rice"], in_tag));
    assert!(!rice.matches(&["farmersdelight:rice", "minecraft:coal"], in_tag));
    let mushrooms = recipes.get("farmersdelight:cooking/mushroom_rice").unwrap();
    assert_eq!(mushrooms.duration, 200);
    assert!(mushrooms.matches(
        &[
            "minecraft:potato",
            "minecraft:brown_mushroom",
            "farmersdelight:rice",
            "minecraft:red_mushroom"
        ],
        in_tag
    ));
    assert!(!mushrooms.matches(
        &[
            "minecraft:potato",
            "minecraft:brown_mushroom",
            "farmersdelight:rice",
            "minecraft:coal"
        ],
        in_tag
    ));
    for mushroom in ["minecraft:red_mushroom", "minecraft:brown_mushroom"] {
        assert!(recipes.has_ingredient(mushroom, in_tag, |recipe| {
            recipe.result.id == "minecraft:mushroom_stew"
        }));
    }
    let dumplings = recipes.get("farmersdelight:cooking/dumplings").unwrap();
    assert_eq!(dumplings.result.count, 2);
    assert!(dumplings.matches(
        &[
            "minecraft:brown_mushroom",
            "minecraft:wheat",
            "farmersdelight:cabbage",
            "farmersdelight:onion"
        ],
        |tag, item| {
            matches!(
                (tag, item),
                ("c:foods/dough", "minecraft:wheat")
                    | ("c:crops/cabbage", "farmersdelight:cabbage")
                    | ("c:crops/onion", "farmersdelight:onion")
            )
        }
    ));
}

#[test]
#[ignore = "set PUMPKIN_AOT_FARMERS_JAR to Farmer's Delight Refabricated 26.3-3.6.30"]
fn cider_definition_and_bottling_match_the_original_jar() {
    use super::AppleCider;
    use pumpkin_nbt::{NbtCompound, tag::NbtTag};

    fn stack(slot: i8, id: &str) -> NbtTag {
        let mut stack = NbtCompound::new();
        stack.put_byte("Slot", slot);
        stack.put_string("id", id.to_owned());
        stack.put_int("count", 1);
        NbtTag::Compound(stack)
    }

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FARMERS_JAR").unwrap());
    let cider = AppleCider::load(&jar).unwrap();
    assert_eq!((cider.stack_size, cider.absorption_ticks), (16, 1200));
    let cache = tempfile::tempdir().unwrap();
    let pot = super::prepare_cooking_pot(&jar, cache.path()).unwrap();
    let recipes = super::CookingRecipes::load(&jar).unwrap();
    let cider_recipe = |recipe: &super::CookingRecipe| recipe.result.id == AppleCider::KEY;
    assert!(recipes.has_ingredient("minecraft:apple", |_, _| false, cider_recipe));
    assert!(recipes.has_ingredient("minecraft:sugar", |_, _| false, cider_recipe));
    assert!(!recipes.has_ingredient("minecraft:coal", |_, _| false, cider_recipe));
    let duration = recipes
        .get("farmersdelight:cooking/apple_cider")
        .unwrap()
        .duration;
    let item = |id: &str| {
        Some(super::PotItem {
            stack_limit: if id == AppleCider::KEY {
                cider.stack_size
            } else {
                64
            },
            remainder: (id == AppleCider::KEY).then_some(AppleCider::CONTAINER),
        })
    };
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "farmersdelight:cooking_pot".to_owned());
    nbt.put_int("CookTime", duration - 1);
    nbt.put_int("CookTimeTotal", duration);
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            stack(0, "minecraft:apple"),
            stack(1, "minecraft:apple"),
            stack(2, "minecraft:sugar"),
            stack(7, "minecraft:bowl"),
        ],
    );
    nbt.put_compound("Inventory", inventory);
    pot.tick_nbt(&mut nbt, true, &recipes, |_, _| false, item)
        .unwrap();
    let inventory = nbt.get_compound("Inventory").unwrap();
    assert_eq!(
        inventory.get_list("Items").unwrap(),
        &[stack(6, AppleCider::KEY), stack(7, "minecraft:bowl"),]
    );
    assert_eq!(
        nbt.get_compound("Container").unwrap().get_string("id"),
        Some(AppleCider::CONTAINER)
    );

    let mut inventory = inventory.clone();
    inventory.put_list(
        "Items",
        vec![stack(6, AppleCider::KEY), stack(7, AppleCider::CONTAINER)],
    );
    nbt.put_compound("Inventory", inventory);
    pot.tick_nbt(&mut nbt, false, &recipes, |_, _| false, item)
        .unwrap();
    let inventory = nbt.get_compound("Inventory").unwrap();
    assert_eq!(
        inventory.get_list("Items").unwrap(),
        &[stack(8, AppleCider::KEY)]
    );
}

#[test]
#[ignore = "set PUMPKIN_AOT_FARMERS_JAR to Farmer's Delight Refabricated 26.3-3.6.30"]
fn cooking_pot_nbt_serves_recipes_and_preserves_other_fields() {
    use pumpkin_nbt::{NbtCompound, tag::NbtTag};

    fn stack(slot: i8, id: &str, count: i32) -> NbtTag {
        let mut stack = NbtCompound::new();
        stack.put_byte("Slot", slot);
        stack.put_string("id", id.to_owned());
        stack.put_int("count", count);
        NbtTag::Compound(stack)
    }

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FARMERS_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let pot = super::prepare_cooking_pot(&jar, cache.path()).unwrap();
    let recipes = super::CookingRecipes::load(&jar).unwrap();
    let mut nbt = NbtCompound::new();
    nbt.put_int("CookTime", 99);
    nbt.put_int("CookTimeTotal", 100);
    nbt.put_string("id", "farmersdelight:cooking_pot".to_owned());
    nbt.put_string("unknown", "keep".to_owned());
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            stack(0, "farmersdelight:rice", 2),
            stack(7, "minecraft:bowl", 2),
        ],
    );
    nbt.put_compound("Inventory", inventory);
    let mut used = NbtCompound::new();
    used.put_int("farmersdelight:cooking/cooked_rice", 4);
    used.put_int("farmersdelight:cooking/mushroom_rice", 2);
    nbt.put_compound("RecipesUsed", used);
    let recipe = recipes.get("farmersdelight:cooking/cooked_rice").unwrap();
    let rice_tag = super::CookingRecipes::jar_tag(&jar, "c:crops/rice").unwrap();
    assert_eq!(rice_tag, ["farmersdelight:rice"]);
    let matches = |tag: &str, id: &str| match tag {
        "c:crops/rice" => rice_tag.iter().any(|item| item == id),
        "minecraft:mushrooms" => {
            matches!(id, "minecraft:red_mushroom" | "minecraft:brown_mushroom")
        }
        _ => false,
    };
    let items = |nbt: &NbtCompound| {
        nbt.get_compound("Inventory")
            .unwrap()
            .get_list("Items")
            .unwrap()
            .to_vec()
    };

    let blocked_state = nbt.clone();
    let idle = pot
        .tick_nbt(&mut nbt, false, &recipes, matches, |_| None)
        .unwrap();
    assert!(!idle.finish_recipe);
    assert_eq!(nbt.get_int("CookTime"), Some(97));
    assert_eq!(items(&nbt), items(&blocked_state));
    nbt.put_int("CookTime", 99);
    assert!(
        pot.tick_nbt(&mut nbt, true, &recipes, matches, |_| None)
            .is_err()
    );
    assert_eq!(nbt, blocked_state);

    let registry = |id: &str| match id {
        "farmersdelight:cooked_rice" => Some(super::PotItem {
            stack_limit: 16,
            remainder: Some("minecraft:bowl"),
        }),
        "farmersdelight:rice"
        | "minecraft:bowl"
        | "minecraft:brown_mushroom"
        | "minecraft:red_mushroom" => Some(super::PotItem {
            stack_limit: 64,
            remainder: None,
        }),
        "minecraft:mushroom_stew" => Some(super::PotItem {
            stack_limit: 1,
            remainder: None,
        }),
        _ => None,
    };
    assert_eq!(recipe.duration, 100);
    let mut invalid = blocked_state.clone();
    let mut used = invalid.get_compound("RecipesUsed").unwrap().clone();
    used.put_string("farmersdelight:cooking/cooked_rice", "invalid".to_owned());
    invalid.put_compound("RecipesUsed", used);
    let expected = invalid.clone();
    assert!(
        pot.tick_nbt(&mut invalid, true, &recipes, matches, registry)
            .is_err()
    );
    assert_eq!(invalid, expected);
    let update = pot
        .tick_nbt(&mut nbt, true, &recipes, matches, registry)
        .unwrap();
    assert!(update.finish_recipe);
    assert_eq!(nbt.get_int("CookTime"), Some(0));
    assert_eq!(nbt.get_string("unknown"), Some("keep"));
    assert_eq!(nbt.get_string("id"), Some("farmersdelight:cooking_pot"));
    assert_eq!(
        nbt.get_compound("Container").unwrap().get_string("id"),
        Some("minecraft:bowl")
    );
    assert_eq!(
        items(&nbt),
        [
            stack(0, "farmersdelight:rice", 1),
            stack(7, "minecraft:bowl", 1),
            stack(8, "farmersdelight:cooked_rice", 1),
        ]
    );
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            stack(6, "farmersdelight:cooked_rice", 1),
            stack(7, "minecraft:bowl", 1),
        ],
    );
    nbt.put_compound("Inventory", inventory);
    nbt.child_tags.remove("Container");
    let before = nbt.clone();
    pot.tick_nbt(&mut nbt, false, &recipes, matches, registry)
        .unwrap();
    assert_eq!(nbt, before);
    assert_eq!(
        nbt.get_compound("RecipesUsed")
            .unwrap()
            .get_int("farmersdelight:cooking/cooked_rice"),
        Some(5)
    );
    assert_eq!(
        nbt.get_compound("RecipesUsed")
            .unwrap()
            .get_int("farmersdelight:cooking/mushroom_rice"),
        Some(2)
    );

    let mut nbt = blocked_state;
    nbt.put_int("CookTime", 199);
    nbt.put_int("CookTimeTotal", 200);
    let mut inventory = NbtCompound::new();
    inventory.put_list(
        "Items",
        vec![
            stack(0, "minecraft:red_mushroom", 2),
            stack(4, "minecraft:brown_mushroom", 2),
            stack(7, "minecraft:bowl", 2),
        ],
    );
    nbt.put_compound("Inventory", inventory);
    let update = pot
        .tick_nbt(&mut nbt, true, &recipes, matches, registry)
        .unwrap();
    assert!(update.finish_recipe);
    assert_eq!(
        items(&nbt),
        [
            stack(0, "minecraft:red_mushroom", 1),
            stack(4, "minecraft:brown_mushroom", 1),
            stack(7, "minecraft:bowl", 1),
            stack(8, "minecraft:mushroom_stew", 1),
        ]
    );
    let mut nbt = before;
    nbt.put_int("CookTime", 99);
    let mut input = NbtCompound::new();
    input.put_string("id", "farmersdelight:rice".to_owned());
    let mut inventory = NbtCompound::new();
    inventory.put_list("Items", vec![NbtTag::Compound(input)]);
    nbt.put_compound("Inventory", inventory);
    assert!(
        pot.tick_nbt(&mut nbt, true, &recipes, matches, registry)
            .unwrap()
            .finish_recipe
    );
    assert_eq!(items(&nbt), [stack(6, "farmersdelight:cooked_rice", 1)]);
}

#[test]
#[ignore = "set PUMPKIN_AOT_FARMERS_JAR to Farmer's Delight Refabricated 26.3-3.6.30"]
fn cooking_pot_collects_experience_once_and_keeps_unrelated_nbt() {
    use pumpkin_nbt::NbtCompound;

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FARMERS_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let recipes = super::CookingRecipes::load(&jar).unwrap();
    for cache_hit in [false, true] {
        let pot = super::prepare_cooking_pot(&jar, cache.path()).unwrap();
        assert_eq!(pot.cache_hit, cache_hit);
        for (roll, expected) in [(0.0, 1), (f64::from(0.35_f32), 0), (0.99, 0)] {
            let mut nbt = NbtCompound::new();
            nbt.put_int("CookTime", 0);
            let mut used = NbtCompound::new();
            used.put_int("farmersdelight:cooking/cooked_rice", 1);
            used.put_int("farmersdelight:cooking/mushroom_stew", 3);
            used.put_int("farmersdelight:cooking/removed_recipe", 50);
            nbt.put_compound("RecipesUsed", used);
            let mut awards = pot.take_experience(&mut nbt, &recipes, || roll).unwrap();
            awards.sort_unstable();
            assert_eq!(awards, if expected == 0 { vec![3] } else { vec![1, 3] });
            assert_eq!(nbt.get_int("CookTime"), Some(0));
            assert!(
                nbt.get_compound("RecipesUsed")
                    .unwrap()
                    .child_tags
                    .is_empty()
            );
            assert!(
                pot.take_experience(&mut nbt, &recipes, || panic!("cleared"))
                    .unwrap()
                    .is_empty()
            );
        }
        let mut nbt = NbtCompound::new();
        let mut used = NbtCompound::new();
        used.put_string("farmersdelight:cooking/cooked_rice", "invalid".into());
        used.put_int("farmersdelight:cooking/mushroom_stew", 3);
        nbt.put_compound("RecipesUsed", used);
        let before = nbt.clone();
        assert!(pot.take_experience(&mut nbt, &recipes, || 0.0).is_err());
        assert_eq!(nbt, before);
    }
}

#[test]
#[ignore = "set PUMPKIN_AOT_FARMERS_JAR to Farmer's Delight Refabricated 26.3-3.6.30"]
fn cooking_pot_transitions_match_the_original_tick() {
    use super::{CookingProgress, MealOutput, prepare_cooking_pot};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FARMERS_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let pot = prepare_cooking_pot(&jar, cache.path()).unwrap();
    assert!(!pot.cache_hit);
    let scenarios = [
        ((9, 100, false, false, None), (7, 100, false)),
        ((1, 100, false, false, None), (0, 100, false)),
        ((98, 100, true, true, Some(100)), (99, 100, false)),
        ((99, 100, true, true, Some(100)), (0, 100, true)),
        ((9, 100, true, true, None), (7, 100, false)),
        ((-3, 100, true, true, None), (0, 100, false)),
        ((-3, 100, true, false, None), (-3, 100, false)),
        ((15, 5, false, false, None), (5, 5, false)),
        ((9, 20, true, true, Some(100)), (10, 100, false)),
        (
            (i32::MAX, 100, true, true, Some(100)),
            (i32::MIN, 100, false),
        ),
        ((i32::MIN, 100, true, true, None), (100, 100, false)),
    ];
    for ((elapsed, duration, heated, has_input, recipe), expected) in scenarios {
        let state = CookingProgress { elapsed, duration };
        let result = pot.progress(state, heated, has_input, recipe);
        assert_eq!(
            (
                result.progress.elapsed,
                result.progress.duration,
                result.finish_recipe
            ),
            expected
        );
    }
    assert_eq!(pot.meal_output(false, false, true), MealOutput::None);
    assert_eq!(
        pot.meal_output(true, false, false),
        MealOutput::MoveToOutput
    );
    assert_eq!(pot.meal_output(true, true, false), MealOutput::None);
    assert_eq!(
        pot.meal_output(true, true, true),
        MealOutput::UseStoredContainer
    );
    let warm = prepare_cooking_pot(&jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(warm.module, pot.module);
    for module in [pot, warm] {
        assert_eq!(module.quick_move_route(8, false), (9, 45, true));
        assert_eq!(module.quick_move_route(9, false), (0, 6, false));
        assert_eq!(module.quick_move_route(44, true), (7, 8, false));
        assert_eq!(module.quick_move_route(1, false), (9, 45, false));
        assert_eq!(module.quick_move_route(7, true), (9, 45, false));
    }
}

#[test]
#[ignore = "set PUMPKIN_AOT_CLUMPS_JAR to the original Clumps Fabric 26.3.2 JAR"]
fn clumps_merges_repeated_values_and_keeps_the_younger_age() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CLUMPS_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let clumps = super::prepare_clumps(&jar, scratch.path()).unwrap();
    assert_eq!(clumps.merge(&mut Vec::new(), 3, 8), 3);
    let mut single = vec![[7, 2]];
    assert_eq!(clumps.merge(&mut single, 3, 8), 3);
    assert_eq!(single, [[7, 2]]);
    let mut entries = vec![[7, 1], [3, 2], [3, 1]];
    let age = clumps.merge(&mut entries, 42, 17);
    assert_eq!(entries, [[3, 3], [7, 1]]);
    assert_eq!(age, 17);
    assert_eq!(clumps.resolve(&entries), (16, true));

    let mut entries = vec![[7, i32::MAX], [7, 1]];
    assert_eq!(clumps.merge(&mut entries, 4, 19), 4);
    assert_eq!(entries, [[7, i32::MIN]]);
}

#[test]
#[ignore = "set PUMPKIN_AOT_CLUMPS_JAR to the original Clumps Fabric 26.3.2 JAR"]
fn clumps_reduce_matches_java_empty_overflow_and_positive_cases() {
    use sha2::{Digest, Sha256};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CLUMPS_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let clumps = super::prepare_clumps(&jar, scratch.path()).unwrap();
    assert!(!clumps.cache_hit);
    for (entries, result) in [
        (&[][..], (1, true)),
        (&[[3, 1], [7, 1]], (10, true)),
        (&[[3, 8], [7, 1]], (31, true)),
        (&[[i32::MAX, 2]], (-2, false)),
        (&[[i32::MAX, 1], [1, 1]], (i32::MIN, false)),
        (&[[i32::MAX, 2], [3, 1]], (1, true)),
        (&[[1, -1], [-1, -1]], (0, false)),
        (&[[0, 10]], (0, false)),
    ] {
        assert_eq!(clumps.resolve(entries), result, "{entries:?}");
    }
    let mut hash = Sha256::new();
    for seed in 0_u32..256 {
        let entries = (0..seed % 17)
            .map(|index| {
                let value = 0x9e3779b9_u32.wrapping_mul(seed + 1).rotate_left(index * 3) ^ index;
                let count = 1664525_u32
                    .wrapping_mul(seed + 1)
                    .wrapping_add(1013904223_u32.wrapping_mul(index + 1));
                (value as i32, count as i32)
            })
            .collect::<std::collections::BTreeMap<_, _>>()
            .into_iter()
            .map(|(value, count)| [value, count])
            .collect::<Vec<_>>();
        let (total, positive) = clumps.resolve(&entries);
        hash.update(format!("{seed}:{total}:{positive}\n"));
    }
    // Actual Clumps Mixin on Fabric with the oracle from tests/fixtures/ClumpsOracle.java.
    assert_eq!(
        super::digest_hex(hash),
        "db5ffb94fd7111953ebc20fd05021c207866c8f3002db26c66ead71cb3ecf605"
    );
    let warm = super::prepare_clumps(&jar, scratch.path()).unwrap();
    assert_eq!(warm.module, clumps.module);
    assert!(warm.cache_hit);
    assert_eq!(warm.resolve(&[[3, 1], [7, 1]]), (10, true));
}

#[test]
#[ignore = "set PUMPKIN_AOT_CLUMPS_JAR to the original Clumps Fabric 26.3.2 JAR"]
fn clumps_rejects_changed_class_before_publishing() {
    const ENTRY: &str = "com/blamejared/clumps/mixin/MixinExperienceOrb.class";
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CLUMPS_JAR").unwrap());
    let mut archive = zip::ZipArchive::new(fs::File::open(jar).unwrap()).unwrap();
    let mut class = bytecode::read_entry(&mut archive, ENTRY, 128 * 1024).unwrap();
    *class.last_mut().unwrap() ^= 1;
    let scratch = tempfile::tempdir().unwrap();
    let changed = scratch.path().join("changed.jar");
    let other = [
        "fabric.mod.json",
        "clumps.mixins.json",
        "com/blamejared/clumps/mixin/ExperienceOrbAccess.class",
    ];
    let contents = other.map(|entry| read_zip_file(&mut archive, entry));
    let files = [
        (ENTRY, class.as_slice()),
        (other[0], contents[0].as_slice()),
        (other[1], contents[1].as_slice()),
        (other[2], contents[2].as_slice()),
    ];
    write_plugin(&changed, &files);
    let cache = scratch.path().join("cache");
    let error = super::prepare_clumps(&changed, &cache).err().unwrap();
    assert!(error.to_string().contains("fuera del perfil AOT"));
    assert!(!cache.exists());
}

#[test]
#[ignore = "set PUMPKIN_AOT_CLUMPS_JAR to the original Clumps Fabric 26.3.2 JAR"]
fn clumps_uses_the_mixins_declared_for_the_fabric_server() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CLUMPS_JAR").unwrap());
    let mut source = zip::ZipArchive::new(fs::File::open(jar).unwrap()).unwrap();
    let names: Vec<_> = source
        .file_names()
        .filter(|name| !name.ends_with('/'))
        .map(str::to_owned)
        .collect();
    let scratch = tempfile::tempdir().unwrap();
    let cache = scratch.path().join("cache");
    let mut metadata: serde_json::Value =
        serde_json::from_slice(&read_zip_file(&mut source, "fabric.mod.json")).unwrap();
    let config = read_zip_file(&mut source, "clumps.mixins.json");
    let other: Vec<_> = names
        .iter()
        .filter(|name| !matches!(name.as_str(), "fabric.mod.json" | "clumps.mixins.json"))
        .map(|name| (name.as_str(), read_zip_file(&mut source, name)))
        .collect();
    let make = |file: &str, metadata: &serde_json::Value, config_path: &str, config: &[u8]| {
        let path = scratch.path().join(file);
        let bytes = serde_json::to_vec(metadata).unwrap();
        let mut entries: Vec<_> = other
            .iter()
            .map(|(name, bytes)| (*name, bytes.as_slice()))
            .collect();
        entries.extend([("fabric.mod.json", bytes.as_slice()), (config_path, config)]);
        write_plugin(&path, &entries);
        path
    };

    metadata["mixins"][0]["environment"] = serde_json::json!("CLIENT");
    let jar = make("client-only.jar", &metadata, "clumps.mixins.json", &config);
    let error = super::prepare_clumps(&jar, &cache)
        .err()
        .expect("client-only Mixin")
        .to_string();
    assert!(
        error.contains("servidor") && error.contains("Clumps"),
        "{error}"
    );
    assert!(!cache.exists());

    metadata["mixins"][0]["environment"] = serde_json::json!("unknown");
    let jar = make("unknown-side.jar", &metadata, "clumps.mixins.json", &config);
    let error = super::prepare_clumps(&jar, &cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("clumps.mixins.json: entorno Fabric desconocido \"unknown\""),
        "{error}"
    );
    assert!(!cache.exists());

    metadata["mixins"] = serde_json::json!(["mixins/renamed.json"]);
    metadata["environment"] = serde_json::json!("SERVER");
    let jar = make("renamed.jar", &metadata, "mixins/renamed.json", &config);
    let clumps = super::prepare_clumps(&jar, &cache).unwrap();
    assert_eq!(clumps.resolve(&[[3, 1], [7, 1]]), (10, true));
    assert!(super::prepare_clumps(&jar, &cache).unwrap().cache_hit);

    let mut modified: serde_json::Value = serde_json::from_slice(&config).unwrap();
    modified["mixins"] = serde_json::json!(["ExperienceOrbAccess"]);
    let jar = make(
        "missing-mixin.jar",
        &metadata,
        "mixins/renamed.json",
        &serde_json::to_vec(&modified).unwrap(),
    );
    let error = super::prepare_clumps(&jar, &cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("MixinExperienceOrb") && error.contains("mixins/renamed.json"),
        "{error}"
    );
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);

    let refmap = scratch.path().join("refmap.jar");
    let metadata_bytes = serde_json::to_vec(&metadata).unwrap();
    let entries = [
        ("fabric.mod.json", metadata_bytes.as_slice()),
        ("mixins/renamed.json", config.as_slice()),
        ("clumps.refmap.json", &br#"{"mappings":{}}"#[..]),
    ];
    write_plugin(&refmap, &entries);
    let error = super::prepare_clumps(&refmap, &cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("clumps.refmap.json") && error.contains("refmap"),
        "{error}"
    );
    metadata["depends"]["minecraft"] = serde_json::json!("1.21.1");
    let incompatible = make(
        "wrong-minecraft.jar",
        &metadata,
        "mixins/renamed.json",
        &config,
    );
    let error = super::prepare_clumps(&incompatible, &cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("depends.minecraft") && error.contains("26.3"),
        "{error}"
    );
    assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn home_module_matches_first_home_and_destination_rules() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let home = super::prepare_homes(&jar, scratch.path()).unwrap();
    assert_eq!(home.literals(), ["sethome", "home"]);
    assert!(!home.becomes_default(0));
    assert!(home.becomes_default(1));
    assert!(!home.becomes_default(2));
    assert_eq!(home.destination(true, [1, 65, -3], [1, 65, -3]), None);
    assert_eq!(
        home.destination(false, [1, 65, -3], [1, 65, -3]),
        Some([1.5, 65.0, -2.5])
    );
    assert_eq!(
        home.destination(true, [2, 65, -3], [1, 65, -3]),
        Some([1.5, 65.0, -2.5])
    );
    assert!(
        super::prepare_homes(&jar, scratch.path())
            .unwrap()
            .cache_hit
    );
}

#[test]
#[ignore = "set PUMPKIN_AOT_BLOCKER_JAR to CommandBlocker 1.7.2"]
fn command_blocker_controls_label_arguments_and_operator_bypass() {
    use super::{CommandFilterMode, prepare_command_blocker};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_BLOCKER_JAR").unwrap());
    let temp = tempfile::tempdir().unwrap();
    let plugin = prepare_command_blocker(&jar, temp.path()).unwrap();
    let rules = ["/worldspawn", "/home private"].map(str::to_owned);
    for (mode, bypass, command, blocked) in [
        (CommandFilterMode::Blacklist, false, "WORLDSPAWN true", true),
        (CommandFilterMode::Blacklist, false, "home PRIVATE", true),
        (
            CommandFilterMode::Blacklist,
            false,
            "home private true",
            true,
        ),
        (CommandFilterMode::Blacklist, false, "home privates", false),
        (CommandFilterMode::Blacklist, false, "say something", false),
        (CommandFilterMode::Blacklist, true, "worldspawn", false),
        (
            CommandFilterMode::Whitelist,
            false,
            "WORLDSPAWN true",
            false,
        ),
        (CommandFilterMode::Whitelist, false, "home private", true),
        (CommandFilterMode::Whitelist, false, "say something", true),
        (CommandFilterMode::Whitelist, true, "say something", false),
    ] {
        assert_eq!(
            plugin.blocks(mode, bypass, command, &rules),
            blocked,
            "{command}"
        );
    }
    assert!(
        prepare_command_blocker(&jar, temp.path())
            .unwrap()
            .cache_hit
    );
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn worldspawn_selects_safe_forced_and_already_there_paths() {
    use super::{WorldSpawnAction, prepare_world_spawn};
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let command = prepare_world_spawn(&jar, scratch.path()).unwrap();
    let spawn = [10, 70, -30];
    let safe = [8, 71, -31];
    assert_eq!(command.literal(), "worldspawn");
    // Results and lookup counts from the original toWorldSpawn on Temurin 25.
    use WorldSpawnAction::{AlreadyThere, NoSafeLocation, Teleport};
    let expected = [
        NoSafeLocation,
        Teleport([10.5, 70.0, -29.5]),
        Teleport([8.5, 71.0, -30.5]),
        Teleport([10.5, 70.0, -29.5]),
        Teleport([8.5, 71.0, -30.5]),
        Teleport([10.5, 70.0, -29.5]),
        AlreadyThere,
        AlreadyThere,
    ];
    for (index, expected) in expected.into_iter().enumerate() {
        let force = index & 1 != 0;
        let same_world = index & 2 != 0;
        let player = if index & 4 == 0 {
            [-10, 90, 30]
        } else if force {
            spawn
        } else {
            safe
        };
        let mut reads = 0;
        let result = command
            .plan(
                (index != 2).then_some(force),
                same_world,
                player,
                spawn,
                |at| {
                    assert_eq!(at, spawn);
                    reads += 1;
                    Ok((index != 0).then_some(safe))
                },
            )
            .unwrap();
        assert_eq!(result, expected, "Java case {index}");
        assert_eq!(reads, usize::from(!force), "Java case {index}");
    }
    let error = command
        .plan(None, true, safe, spawn, |_| Err("world unavailable".into()))
        .unwrap_err();
    assert_eq!(error.to_string(), "world unavailable");
    assert!(prepare_world_spawn(&jar, scratch.path()).unwrap().cache_hit);
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn safe_position_follows_original_order_and_reads_world() {
    use super::{BlockSample, prepare_safe_position};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let search = prepare_safe_position(&jar, scratch.path()).unwrap();
    let air = BlockSample {
        name: "air",
        collision_empty: true,
    };
    let stone = BlockSample {
        name: "stone",
        collision_empty: false,
    };
    let fire = BlockSample {
        name: "fire",
        collision_empty: true,
    };

    let mut reads = Vec::new();
    let found = search
        .find([8, 60, -8], |pos| {
            reads.push(pos);
            Some(match pos {
                [7, 58, -9] | [8, 58, -9] => stone,
                [7, 60, -9] => fire,
                _ => air,
            })
        })
        .unwrap();
    assert_eq!(found, Some([8, 59, -9]));
    assert_eq!(&reads[..3], &[[8, 59, -8], [8, 60, -8], [8, 61, -8]]);
    assert!(
        reads.iter().position(|p| *p == [7, 58, -9]).unwrap()
            < reads.iter().position(|p| *p == [8, 58, -9]).unwrap()
    );
    assert_eq!(search.find([8, 60, -8], |_| Some(air)).unwrap(), None);
    let mut missing = 0;
    assert!(
        search
            .find([8, 60, -8], |_| {
                missing += 1;
                None
            })
            .is_err()
    );
    assert_eq!(missing, 1);
    assert!(
        prepare_safe_position(&jar, scratch.path())
            .unwrap()
            .cache_hit
    );
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn safe_position_matches_java_results_and_world_read_trace() {
    use super::{BlockSample, prepare_safe_position};
    use sha2::{Digest, Sha256};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let search = prepare_safe_position(&jar, scratch.path()).unwrap();
    let names = [
        "stone",
        "water",
        "air",
        "fire",
        "lava",
        "flowing_lava",
        "soul_fire",
        "powder_snow",
        "end_gateway",
        "end_portal",
        "nether_portal",
    ];
    let mut hash = Sha256::new();
    for seed in 0_i32..256 {
        let origin = [
            if seed < 8 {
                i32::MIN + seed % 2
            } else {
                seed - 128
            },
            60 + seed % 11,
            if seed < 8 { i32::MAX } else { 128 - seed * 3 },
        ];
        let mut trace = 0xcbf29ce484222325_u64;
        let mut reads = 0;
        let found = search
            .find(origin, |pos @ [x, y, z]| {
                reads += 1;
                for axis in pos {
                    trace = (trace ^ u64::from(axis as u32)).wrapping_mul(0x100000001b3);
                }
                let id = if seed < 8 {
                    let radius = seed % 4;
                    if x == origin[0].wrapping_sub(radius)
                        && z == origin[2].wrapping_sub(radius)
                        && y == origin[1].wrapping_sub(radius + 1)
                        && seed != 7
                    {
                        seed / 4
                    } else {
                        2
                    }
                } else {
                    let mixed = seed
                        .wrapping_mul(1664525)
                        .wrapping_add(x.wrapping_mul(1013904223))
                        .wrapping_add(y.wrapping_mul(104729))
                        .wrapping_add(z.wrapping_mul(8191));
                    let id = mixed.rem_euclid(23);
                    if id < names.len() as i32 { id } else { 2 }
                };
                Some(BlockSample {
                    name: names[id as usize],
                    collision_empty: id != 0,
                })
            })
            .unwrap();
        let result = found.map_or_else(|| "-".to_owned(), |[x, y, z]| format!("{x},{y},{z}"));
        hash.update(format!("{seed}:{result}:{reads}:{trace:016x}\n"));
    }
    // Original tools.getSafeBlockPos on Temurin 25 with the same synthetic worlds.
    assert_eq!(
        super::digest_hex(hash),
        "3b546d47b9db3958ddf76f71dce3b75f0bf56d9ae99dab37c430290f7ac48ba0"
    );
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn safe_position_uses_changed_bytecode_and_limits_loops() {
    use super::{BlockSample, prepare_safe_position};
    use cafebabe::bytecode::Opcode;

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let class = bytecode::read_class(fs::File::open(&jar).unwrap()).unwrap();
    let parsed = cafebabe::parse_class(&class).unwrap();
    let method = parsed
        .methods
        .iter()
        .find(|m| m.name == "getSafeBlockPos")
        .unwrap();
    let body = bytecode::code_body(method).unwrap();
    let start = body.code.as_ptr() as usize - class.as_ptr() as usize;
    let outer_increment = body
        .bytecode
        .as_ref()
        .unwrap()
        .opcodes
        .iter()
        .find(|(_, opcode)| matches!(opcode, Opcode::Iinc(2, 1)))
        .unwrap()
        .0;
    let from_world = |pos| {
        let floor = pos == [-1, 58, -1];
        Some(BlockSample {
            name: if floor { "stone" } else { "air" },
            collision_empty: !floor,
        })
    };
    let original = prepare_safe_position(&jar, scratch.path()).unwrap();
    assert_eq!(
        original.find([0, 60, 0], from_world).unwrap(),
        Some([-1, 59, -1])
    );

    let variant = scratch.path().join("second-shell.jar");
    let mut changed = class.clone();
    changed[start] = 0x05; // iconst_2 instead of iconst_1
    let entry = format!("{}.class", bytecode::CLASS);
    write_plugin(&variant, &[(&entry, &changed)]);
    let search = prepare_safe_position(&variant, scratch.path()).unwrap();
    assert_ne!(original.module, search.module);
    assert_eq!(search.find([0, 60, 0], from_world).unwrap(), None);

    let variant = scratch.path().join("invalid-local.jar");
    changed.clone_from(&class);
    assert_eq!(changed[start + 35], 0x1c); // iload_2
    changed[start + 35] = 0x2c; // aload_2
    write_plugin(&variant, &[(&entry, &changed)]);
    let error = prepare_safe_position(&variant, scratch.path())
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("getSafeBlockPos") && error.contains("@35"),
        "{error}"
    );

    let variant = scratch.path().join("unframed-branch.jar");
    changed.clone_from(&class);
    assert_eq!(changed[start + 27..start + 30], [0x99, 0, 8]);
    changed[start + 29] = 9; // Existing instruction @36 without a declared frame.
    write_plugin(&variant, &[(&entry, &changed)]);
    let error = prepare_safe_position(&variant, scratch.path())
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("@36") && error.contains("StackMapTable"),
        "{error}"
    );

    let predicate = parsed
        .methods
        .iter()
        .find(|m| m.name == "isBlockPosSafe")
        .unwrap();
    let predicate = bytecode::code_body(predicate).unwrap().code;
    let predicate_start = predicate.as_ptr() as usize - class.as_ptr() as usize;
    let variant = scratch.path().join("collision-at-other-position.jar");
    changed.clone_from(&class);
    assert_eq!(changed[predicate_start + 100], 0x2c);
    changed[predicate_start + 100] = 0x2a; // Use the origin instead of the sampled floor position.
    write_plugin(&variant, &[(&entry, &changed)]);
    let invalid_shape = prepare_safe_position(&variant, scratch.path()).unwrap();
    let error = invalid_shape.find([0, 60, 0], from_world).unwrap_err();
    assert!(error.to_string().contains("posición consultada"), "{error}");

    let variant = scratch.path().join("nonterminating-search.jar");
    changed.clone_from(&class);
    assert_eq!(
        changed[start + outer_increment..start + outer_increment + 3],
        [0x84, 0x02, 0x01]
    );
    changed[start + outer_increment + 2] = 0; // keep repeating the first shell
    write_plugin(&variant, &[(&entry, &changed)]);
    let search = prepare_safe_position(&variant, scratch.path()).unwrap();
    let error = search
        .find([0, 60, 0], |_| {
            Some(BlockSample {
                name: "air",
                collision_empty: true,
            })
        })
        .unwrap_err();
    assert!(error.to_string().contains("límite de ejecución"));
}

#[test]
#[ignore = "set PUMPKIN_AOT_BUKKIT_JAR to the original HNoJoinMessage 1.0.0 JAR"]
fn bukkit_handler_effect_is_determined_by_bytecode() {
    use super::{BukkitEvent, prepare_bukkit};
    use cafebabe::bytecode::Opcode;

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_BUKKIT_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let cache = scratch.path().join("cache");
    let original = prepare_bukkit(&jar, &cache).unwrap();
    assert!(!original.cache_hit);
    assert!(original.suppresses(BukkitEvent::Join).unwrap());
    assert!(original.suppresses(BukkitEvent::Quit).unwrap());
    assert!(prepare_bukkit(&jar, &cache).unwrap().cache_hit);

    let source = fs::File::open(&jar).unwrap();
    let mut archive = zip::ZipArchive::new(source).unwrap();
    let class_path = "com/hnojoinmessage/HNoJoinMessage.class";
    let mut class = read_zip_file(&mut archive, class_path);
    let descriptor = read_zip_file(&mut archive, "plugin.yml");
    let parsed = cafebabe::parse_class(&class).unwrap();
    let handler = parsed.methods.iter().find(|m| m.name == "onJoin").unwrap();
    let body = super::bytecode::code_body(handler).unwrap();
    let start = body.code.as_ptr() as usize - class.as_ptr() as usize;
    assert!(matches!(
        body.bytecode.as_ref().unwrap().opcodes[2].1,
        Opcode::Invokevirtual(_)
    ));

    let mut bad = class.clone();
    bad[start] = 0x03; // iconst_0 instead of aload_1
    let invalid = scratch.path().join("invalid.jar");
    write_plugin(&invalid, &[("plugin.yml", &descriptor), (class_path, &bad)]);
    let error = prepare_bukkit(&invalid, &cache).err().unwrap().to_string();
    assert!(error.contains("onJoin") && error.contains("@0"), "{error}");

    let paper = scratch.path().join("paper.jar");
    write_plugin(
        &paper,
        &[
            ("plugin.yml", &descriptor),
            (class_path, &class),
            ("paper-plugin.yml", b"name: PaperPlugin\n"),
        ],
    );
    let error = prepare_bukkit(&paper, &cache).err().unwrap().to_string();
    assert!(error.contains("paper-plugin.yml"), "{error}");

    class[start..start + 5].fill(0); // Replace the setter with nop instructions.
    let changed = scratch.path().join("changed.jar");
    write_plugin(
        &changed,
        &[("plugin.yml", &descriptor), (class_path, &class)],
    );
    let replacement = prepare_bukkit(&changed, &cache).unwrap();
    assert_ne!(replacement.module, original.module);
    assert!(!replacement.suppresses(BukkitEvent::Join).unwrap());
    assert!(replacement.suppresses(BukkitEvent::Quit).unwrap());
    assert!(original.suppresses(BukkitEvent::Join).unwrap());
}

#[test]
#[ignore = "set PUMPKIN_AOT_FARMERS_JAR to Farmer's Delight Refabricated 26.3-3.6.30"]
fn cooking_comparator_compiles_branches_and_float_arithmetic_from_the_jar() {
    use super::prepare_cooking_pot;

    const MATH: &str = "vectorwing/farmersdelight/common/utility/MathUtils.class";
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FARMERS_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let cache = scratch.path().join("cache");
    let native = prepare_cooking_pot(&jar, &cache).unwrap();
    let full = [[64, 64]; 9];
    assert_eq!(native.comparator_signal(&[]).unwrap(), 0);
    assert_eq!(native.comparator_signal(&[[0, 0]; 9]).unwrap(), 0);
    assert_eq!(native.comparator_signal(&full).unwrap(), 15);
    let mut mixed = [[0, 0]; 9];
    mixed[0] = [64, 64];
    mixed[1] = [16, 16];
    mixed[7] = [64, 64];
    assert_eq!(native.comparator_signal(&mixed).unwrap(), 5);
    assert_eq!(native.comparator_signal(&[[99, 120]; 9]).unwrap(), 15);
    assert!(prepare_cooking_pot(&jar, &cache).unwrap().cache_hit);

    let mut archive = zip::ZipArchive::new(fs::File::open(&jar).unwrap()).unwrap();
    let original = read_zip_file(&mut archive, MATH);
    let names = [
        "vectorwing/farmersdelight/common/block/entity/CookingPotBlockEntity.class",
        "vectorwing/farmersdelight/common/block/entity/container/CookingPotMenu.class",
        "vectorwing/farmersdelight/common/block/entity/CookingPotBlockEntity$1.class",
        "vectorwing/farmersdelight/refabricated/inventory/ItemStackHandler.class",
    ];
    let originals = names.map(|name| read_zip_file(&mut archive, name));
    let variant = |name: &str, math: &[u8]| {
        let path = scratch.path().join(name);
        let mut files: Vec<_> = names
            .into_iter()
            .zip(originals.iter().map(Vec::as_slice))
            .collect();
        files.push((MATH, math));
        write_plugin(&path, &files);
        path
    };
    let mut changed = original.clone();
    let [offset] = changed
        .windows(5)
        .enumerate()
        .filter_map(|(index, bytes)| (bytes == [4, 0x41, 0x60, 0, 0]).then_some(index))
        .collect::<Vec<_>>()[..]
    else {
        panic!("Falta la constante float 14.0 en el JAR de referencia");
    };
    changed[offset + 1..offset + 5].copy_from_slice(&7.0_f32.to_be_bytes());
    let changed = prepare_cooking_pot(&variant("scale.jar", &changed), &cache).unwrap();
    assert_eq!(changed.comparator_signal(&full).unwrap(), 8);
    assert_ne!(changed.module, native.module);

    let mut infinite = original.clone();
    infinite[offset + 1..offset + 5].copy_from_slice(&f32::NEG_INFINITY.to_be_bytes());
    let infinite = prepare_cooking_pot(&variant("infinite.jar", &infinite), &cache).unwrap();
    let error = infinite.comparator_signal(&full).unwrap_err().to_string();
    assert!(error.contains("-2147483647"), "{error}");

    let mut bad_frame = original.clone();
    let frame = [0, 6, 6, 254, 0, 5, 1, 2, 1, 49, 250, 0, 5, 86, 1, 255];
    let offset = bad_frame
        .windows(frame.len())
        .position(|bytes| bytes == frame)
        .unwrap();
    bad_frame[offset + 7] = 1; // The frame at PC 12 declares an int where local 2 is a float.
    let error = prepare_cooking_pot(&variant("bad-frame.jar", &bad_frame), &cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("@12: locales incompatibles con StackMapTable"),
        "{error}"
    );

    let class = cafebabe::parse_class(&original).unwrap();
    let method = class
        .methods
        .iter()
        .find(|method| method.name == "calcRedstoneFromItemHandler")
        .unwrap();
    let body = super::bytecode::code_body(method).unwrap();
    let start = body.code.as_ptr() as usize - original.as_ptr() as usize;
    let mut malformed = original;
    assert_eq!(&malformed[start + 1..start + 4], &[0xc7, 0, 5]);
    malformed[start + 3] = 1;
    let error = prepare_cooking_pot(&variant("bad-branch.jar", &malformed), &cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("MathUtils.calcRedstoneFromItemHandler"),
        "{error}"
    );
    assert!(error.contains("opcode at offset 1"), "{error}");
}

fn read_zip_file(archive: &mut zip::ZipArchive<fs::File>, path: &str) -> Vec<u8> {
    use std::io::Read;

    let mut bytes = Vec::new();
    archive
        .by_name(path)
        .unwrap()
        .read_to_end(&mut bytes)
        .unwrap();
    bytes
}

fn write_plugin(path: &Path, entries: &[(&str, &[u8])]) {
    let mut archive = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for &(name, bytes) in entries {
        archive
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(bytes).unwrap();
    }
    archive.finish().unwrap();
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn prepared_method_runs_after_jar_and_cache_are_removed() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let instance = tempfile::tempdir().unwrap();
    let copy = instance.path().join("mod.jar");
    let cache = instance.path().join("cache");
    fs::copy(jar, &copy).unwrap();

    let prepared = super::prepare(&copy, &cache).unwrap();
    fs::remove_file(copy).unwrap();
    fs::remove_dir_all(cache).unwrap();

    assert_eq!(
        prepared.invoke(Some([-0.01, -2.5, 44.999])).unwrap(),
        Some([-1, -2, 44])
    );
    assert_eq!(prepared.invoke(None).unwrap(), None);
    assert_eq!(
        prepared.invoke(Some([12.5, 49.0, 12.5])).unwrap(),
        Some([12, 49, 12])
    );
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn original_jar_matches_java_reference() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    for (index, (input, expected)) in [
        ([12.5, 49.0, 12.5], [12, 49, 12]),
        ([-0.01, -2.5, 44.999], [-1, -2, 44]),
        ([-0.0, 2.5, 0.0], [0, 3, 0]),
        ([1.9, 2_147_483_648.0, -1.01], [1, i32::MIN, -2]),
        ([f64::NAN; 3], [0; 3]),
        (
            [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY],
            [i32::MAX, -1, i32::MIN],
        ),
        (
            [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::INFINITY],
            [i32::MIN, 0, i32::MAX],
        ),
        (
            [-1.0, f64::from_bits(0.5_f64.to_bits() - 1), 1.0],
            [-1, 0, 1],
        ),
        (
            [0.0, f64::from_bits((-0.5_f64).to_bits() + 1), 0.0],
            [0, -1, 0],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let run = execute(&jar, cache.path(), Some(input)).unwrap();
        assert_eq!(run.value, Some(expected));
        assert_eq!(run.cache_hit, index > 0);
    }
    assert_eq!(execute(&jar, cache.path(), None).unwrap().value, None);
}

#[test]
#[ignore = "set PUMPKIN_AOT_TEST_JAR to the original Teleport Commands 1.3.5 JAR"]
fn changes_in_bytecode_change_native_output_and_invalidate_cache() {
    use cafebabe::bytecode::Opcode;

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_TEST_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let cache = scratch.path().join("cache");
    let input = Some([-0.01, -2.5, 44.999]);
    let base = execute(&jar, &cache, input).unwrap();
    let mut bytes = bytecode::read_class(fs::File::open(&jar).unwrap()).unwrap();
    let class = cafebabe::parse_class(&bytes).unwrap();
    let code = bytecode::method_code(&class).unwrap();
    let start = code.code.as_ptr() as usize - bytes.as_ptr() as usize;
    let [first, _, last] = code
        .bytecode
        .as_ref()
        .unwrap()
        .opcodes
        .iter()
        .filter_map(|(offset, op)| matches!(op, Opcode::Invokevirtual(_)).then_some(start + offset))
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    bytes.copy_within(last + 1..last + 3, first + 1);

    let modified = scratch.path().join("modified.jar");
    make_jar(&modified, &bytes);
    let variant = execute(&modified, &cache, input).unwrap();
    assert_ne!(variant.module, base.module);
    assert!(!variant.cache_hit);
    assert_eq!(variant.value, Some([44, -2, 44]));

    let invalid = scratch.path().join("invalid.jar");
    bytes[start + 3] = 0x8e; // d2i cannot pop the uninitialized BlockPos from this stack.
    make_jar(&invalid, &bytes);
    let error = execute(&invalid, &cache, input).err().unwrap().to_string();
    assert!(error.contains("roundedBlockPos") && error.contains("bytecode @3: D2i"));
    assert_eq!(
        fs::read_dir(&cache)
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| entry.path().join("module.so").exists())
            .count(),
        2
    );
    assert!(execute(&jar, &cache, input).unwrap().cache_hit);

    fs::write(&base.module, b"corrupted ELF").unwrap();
    let repaired = execute(&jar, &cache, input).unwrap();
    assert!(!repaired.cache_hit);
    assert_eq!(repaired.value, base.value);
    assert!(execute(&modified, &cache, input).unwrap().cache_hit);
}

fn make_jar(path: &Path, class: &[u8]) {
    let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
    writer
        .start_file(
            format!("{}.class", bytecode::CLASS),
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
    writer.write_all(class).unwrap();
    writer.finish().unwrap();
}
#[test]
#[ignore = "set PUMPKIN_AOT_TECH_REBORN_JAR to Tech Reborn 6.2.1"]
fn cable_budget_and_split_match_tech_reborn() {
    use super::prepare_cable_tick;
    use std::num::NonZeroU32;

    let jar = std::env::var_os("PUMPKIN_AOT_TECH_REBORN_JAR").unwrap();
    let jar = std::path::Path::new(&jar);
    let cache = tempfile::tempdir().unwrap();
    let cable = prepare_cable_tick(jar, cache.path()).unwrap();
    assert!(!cable.cache_hit);
    let counts = |count| NonZeroU32::new(count).unwrap();

    for (amount, dispatched, pending, rate, expected) in [
        (65, 0, 2, 32, 32),
        (65, 3, 1, 32, 32),
        (30, 0, 2, 32, 15),
        (30, 0, 1, 32, 30),
        (33, 0, 2, 32, 16),
        (33, 16, 1, 32, 17),
        (1, 0, 2, 32, 0),
        (-33, 0, 2, 32, -16),
        (i64::MIN, 1, 2, i64::MAX, 4_611_686_018_427_387_903),
        (i64::MAX, 0, u32::MAX, i64::MAX, 2_147_483_648),
        (i64::MAX, 0, 1, 2_147_483_656, 2_147_483_656),
    ] {
        assert_eq!(
            cable.dispatch_limit(amount, dispatched, counts(pending), rate),
            expected
        );
    }
    for (energy, members, expected) in [
        (33, 2, 16),
        (-33, 2, -16),
        (17, 1, 17),
        (256, 2, 128),
        (i64::MAX, u32::MAX, 2_147_483_648),
    ] {
        assert_eq!(cable.buffer_share(energy, counts(members)), expected);
    }
    let warm = prepare_cable_tick(jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(warm.module, cable.module);
    assert_eq!(warm.buffer_share(33, counts(2)), 16);
}

#[test]
#[ignore = "set PUMPKIN_AOT_DISCOVERED_BUKKIT_JAR to the original NoJoinLeaveMessages JAR"]
fn bukkit_discovers_original_plugin_from_descriptor() {
    use super::{BukkitEvent, BukkitPriority, prepare_bukkit};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_DISCOVERED_BUKKIT_JAR").unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let cold = prepare_bukkit(&jar, scratch.path()).unwrap();
    assert!(!cold.cache_hit);
    assert!(cold.suppresses(BukkitEvent::Join).unwrap());
    assert!(cold.suppresses(BukkitEvent::Quit).unwrap());
    assert_eq!(cold.descriptor.name, "NoJoinLeaveMessages");
    assert_eq!(cold.descriptor.version, "1.0-SNAPSHOT");
    assert_eq!(cold.priority(BukkitEvent::Join), BukkitPriority::Normal);
    assert_eq!(cold.priority(BukkitEvent::Quit), BukkitPriority::Normal);
    assert_eq!(
        cold.enable_log(),
        Some("NoJoinLeaveMessages Plugin aktiviert!")
    );
    assert_eq!(
        cold.disable_log(),
        Some("NoJoinLeaveMessages Plugin deaktiviert!")
    );
    let warm = prepare_bukkit(&jar, scratch.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(cold.module, warm.module);
    assert_eq!(warm.enable_log(), cold.enable_log());
    assert_eq!(warm.priority(BukkitEvent::Join), BukkitPriority::Normal);

    let mut archive = zip::ZipArchive::new(fs::File::open(&jar).unwrap()).unwrap();
    let class_path = "de/Sn1pex/noJoinLeaveMessages/NoJoinLeaveMessages.class";
    let class = read_zip_file(&mut archive, class_path);
    let base = String::from_utf8(read_zip_file(&mut archive, "plugin.yml")).unwrap();
    let invalid = scratch.path().join("invalid.jar");
    for (main_entry, descriptor, diagnostic) in [
        (
            class_path,
            format!("{base}\ndepend: [AnotherPlugin]\n"),
            "depend",
        ),
        (
            "a/B.class",
            base.replace("de.Sn1pex.noJoinLeaveMessages.NoJoinLeaveMessages", "a.B"),
            "contiene otra clase",
        ),
        (class_path, base.replace("'1.20'", "'99.1'"), "api-version"),
    ] {
        write_plugin(
            &invalid,
            &[("plugin.yml", descriptor.as_bytes()), (main_entry, &class)],
        );
        let error = prepare_bukkit(&invalid, scratch.path()).err().unwrap();
        assert!(error.to_string().contains(diagnostic), "{error}");
    }
    assert!(prepare_bukkit(&jar, scratch.path()).unwrap().cache_hit);
}

#[test]
#[ignore = "set PUMPKIN_AOT_CLUMPS_JAR to the original Fabric Clumps 26.3.2 JAR"]
fn clumps_mending_uses_java_truncation_and_wrapping() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CLUMPS_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let cold = super::prepare_clumps(&jar, cache.path()).unwrap();
    assert!(!cold.cache_hit);
    let warm = super::prepare_clumps(&jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    for module in [&cold, &warm] {
        for (xp, damage, expected) in [
            (0, 4, (0, 0)),
            (2, 0, (0, 0)),
            (1, 1, (1, 0)),
            (1, 3, (2, 1)),
            (3, 9, (6, 3)),
            (3, 5, (5, 2)),
            (50_000, 80_000, (80_000, -2_949)),
        ] {
            assert_eq!(module.mend_step(xp, damage), expected);
        }
    }
}

#[test]
#[ignore = "set PUMPKIN_AOT_NEOFORGE_CLUMPS_JAR to the original Clumps NeoForge 26.3.2 JAR"]
fn clumps_neoforge_uses_the_same_native_orb_operations() {
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_NEOFORGE_CLUMPS_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let cold = super::prepare_clumps(&jar, cache.path()).unwrap();
    assert!(!cold.cache_hit);
    let warm = super::prepare_clumps(&jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(cold.module, warm.module);
    for clumps in [cold, warm] {
        let mut entries = vec![[7, 1], [3, 1], [3, 1]];
        assert_eq!(clumps.merge(&mut entries, 42, 17), 17);
        assert_eq!(entries, [[3, 2], [7, 1]]);
        assert_eq!(clumps.resolve(&entries), (13, true));
        assert_eq!(clumps.mend_step(7, 8), (8, 4));
    }
}

#[test]
#[ignore = "set PUMPKIN_AOT_CONCAT_BUKKIT_JAR to the original SimpleJoinMessages 1.0 JAR"]
fn bukkit_compiles_the_real_string_concat_plugin() {
    use super::{BukkitAnnouncement, BukkitEvent, prepare_bukkit};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_CONCAT_BUKKIT_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let cold = prepare_bukkit(&jar, cache.path()).unwrap();
    assert_eq!(cold.descriptor.name, "SimpleJoinMessages");
    assert!(!cold.cache_hit);
    let warm = prepare_bukkit(&jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(warm.module, cold.module);

    for plugin in [cold, warm] {
        for username in ["HybridProbe", "Ålex", ""] {
            for (event, prefix) in [
                (BukkitEvent::Join, "§8[§a+§8] §7"),
                (BukkitEvent::Quit, "§8[§c-§8] §7"),
            ] {
                let BukkitAnnouncement::Replace(text) =
                    plugin.announcement(event, username).unwrap()
                else {
                    panic!("expected a replacement message");
                };
                assert_eq!(text, format!("{prefix}{username}"));
            }
        }
    }
    let mut archive = zip::ZipArchive::new(fs::File::open(&jar).unwrap()).unwrap();
    let entry = "me/crainerbunny/simpleJoinMessages/SimpleJoinMessages.class";
    let mut class = read_zip_file(&mut archive, entry);
    let bootstrap = b"java/lang/invoke/StringConcatFactory";
    let offset = class
        .windows(bootstrap.len())
        .position(|bytes| bytes == bootstrap)
        .unwrap();
    class[offset] = b'J';
    let descriptor = read_zip_file(&mut archive, "plugin.yml");
    let changed = cache.path().join("changed.jar");
    write_plugin(&changed, &[("plugin.yml", &descriptor), (entry, &class)]);
    let invalid_cache = cache.path().join("invalid");
    let error = prepare_bukkit(&changed, &invalid_cache)
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("onPlayerJoin") && error.contains("@34"),
        "{error}"
    );
    assert!(!invalid_cache.exists());
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_unknown_fabric_command_callbacks_and_reuses_modules() {
    use super::fabric_command::{FabricEffect, inspect_fabric_command, prepare_fabric_command};

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    for (mod_id, name, text, result) in [
        ("seedling", "atlasnote", "Coordinates-ready", 7),
        ("caldera", "summitnote", "Summit-online", 2),
    ] {
        let jar = root.join(format!("{mod_id}.jar"));
        let discovery = inspect_fabric_command(&jar).unwrap().unwrap();
        assert_eq!(discovery.id, mod_id);
        assert_eq!(discovery.command, name);
        let cold = prepare_fabric_command(&jar, cache.path()).unwrap();
        let warm = prepare_fabric_command(&jar, cache.path()).unwrap();
        assert!(!cold.cache_hit && warm.cache_hit);
        assert_eq!(cold.module, warm.module);
        for module in [&cold, &warm] {
            assert_eq!(
                module.run(&[]).unwrap(),
                FabricEffect::Message {
                    message: text.into(),
                    result
                }
            );
        }
    }
    let rejected = root.join("rejected.jar");
    let error = inspect_fabric_command(&rejected).err().unwrap().to_string();
    assert!(error.contains("bytecode @"), "{error}");
    assert!(prepare_fabric_command(&rejected, cache.path()).is_err());

    let jar = root.join("arithmetic.jar");
    let module = prepare_fabric_command(&jar, cache.path()).unwrap();
    let argument = &module.identity.arguments[0];
    assert_eq!(
        (argument.name.as_str(), argument.min, argument.max),
        ("amount", i32::MIN, 40)
    );
    for (input, result) in [(i32::MIN, -2147483646), (-8, -22), (0, 2), (40, 122)] {
        assert_eq!(
            module.run(&[input]).unwrap(),
            FabricEffect::Message {
                message: format!("Total={result} points").into(),
                result,
            }
        );
    }
    assert!(module.run(&[]).is_err());
    assert!(module.run(&[41]).is_err());
    let error = inspect_fabric_command(&root.join("bad_argument.jar"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("bytecode @0"), "{error}");

    let jar = root.join("world_write.jar");
    let module = prepare_fabric_command(&jar, cache.path()).unwrap();
    assert_eq!(module.identity.command, "paintblock");
    assert_eq!(
        module.identity.permission,
        super::fabric_command::CommandPermission::Level(2)
    );
    assert_eq!(module.identity.block.as_deref(), Some("gold_block"));
    for height in [140, 150, 155] {
        assert_eq!(
            module.run(&[height]).unwrap(),
            FabricEffect::SetBlock([8, height, 8])
        );
    }
    assert!(module.run(&[156]).is_err());
    let warm = prepare_fabric_command(&jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(
        warm.run(&[141]).unwrap(),
        FabricEffect::SetBlock([8, 141, 8])
    );
    let error = inspect_fabric_command(&root.join("wrong_update.jar"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("Level.setBlockAndUpdate"), "{error}");

    let jar = root.join("world_read.jar");
    let cold = prepare_fabric_command(&jar, cache.path()).unwrap();
    let warm = prepare_fabric_command(&jar, cache.path()).unwrap();
    assert!(!cold.cache_hit && warm.cache_hit);
    for module in [&cold, &warm] {
        assert_eq!(module.identity.block.as_deref(), Some("gold_block"));
        assert_eq!(
            module.identity.permission,
            super::fabric_command::CommandPermission::Level(0)
        );
        assert_eq!(
            module.run(&[144]).unwrap(),
            FabricEffect::CheckBlock([8, 144, 8])
        );
        assert!(module.run(&[156]).is_err());
        for (matches, text, result) in [(true, "Gold-present", 4), (false, "Gold-absent", -2)] {
            assert_eq!(
                module.finish_block_check(&[144], matches).unwrap(),
                FabricEffect::Message {
                    message: text.into(),
                    result
                }
            );
        }
    }
    let error = inspect_fabric_command(&root.join("wrong_predicate.jar"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("getBlockState"), "{error}");

    let jar = root.join("world_replace.jar");
    let cold = prepare_fabric_command(&jar, cache.path()).unwrap();
    let warm = prepare_fabric_command(&jar, cache.path()).unwrap();
    assert!(!cold.cache_hit && warm.cache_hit);
    for module in [&cold, &warm] {
        assert_eq!(module.identity.command, "gildstone");
        assert_eq!(
            module.identity.permission,
            super::fabric_command::CommandPermission::Level(2)
        );
        assert_eq!(module.identity.block.as_deref(), Some("gold_block"));
        assert_eq!(module.identity.expected_block.as_deref(), Some("stone"));
        assert_eq!(
            module.run(&[140]).unwrap(),
            FabricEffect::SetBlock([8, 140, 8])
        );
        assert_eq!(
            module.run(&[155]).unwrap(),
            FabricEffect::SetBlock([8, 155, 8])
        );
        assert!(module.run(&[156]).is_err());
    }
    let error = inspect_fabric_command(&root.join("wrong_replace.jar"))
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("deben usar el mismo nivel y BlockPos"),
        "{error}"
    );

    let jar = root.join("world_columns.jar");
    let cold = prepare_fabric_command(&jar, cache.path()).unwrap();
    let warm = prepare_fabric_command(&jar, cache.path()).unwrap();
    assert!(!cold.cache_hit && warm.cache_hit);
    for module in [&cold, &warm] {
        let specs: Vec<_> = module
            .identity
            .arguments
            .iter()
            .map(|spec| (spec.name.as_str(), spec.min, spec.max))
            .collect();
        assert_eq!(specs, [("height", 140, 155), ("column", 7, 10)]);
        assert_eq!(
            module.run(&[140, 10]).unwrap(),
            FabricEffect::SetBlock([10, 140, 8])
        );
        assert_eq!(
            module.run(&[155, 7]).unwrap(),
            FabricEffect::SetBlock([7, 155, 8])
        );
        for invalid in [&[][..], &[150], &[150, 11], &[8, 150], &[150, 8, 0]] {
            assert!(module.run(invalid).is_err(), "{invalid:?}");
        }
    }
    let error = inspect_fabric_command(&root.join("duplicate_arguments.jar"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("argumento \"height\" duplicado"), "{error}");

    let declared = prepare_fabric_command(&root.join("maximum_arity.jar"), cache.path()).unwrap();
    assert_eq!(declared.identity.arguments.len(), 16);
    let inputs: Vec<_> = (10..26).collect();
    assert_eq!(
        declared.run(&inputs).unwrap(),
        FabricEffect::Message {
            message: "Arguments accepted".into(),
            result: 15
        },
    );
    let error = inspect_fabric_command(&root.join("excess_arity.jar"))
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("demasiados argumentos"), "{error}");
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_ordered_command_bundle_into_one_cached_library() {
    use super::fabric_command::{FabricEffect, inspect_fabric_commands, prepare_fabric_commands};
    use std::borrow::Cow;

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let jar = root.join("command_bundle.jar");
    let commands = inspect_fabric_commands(&jar).unwrap().unwrap();
    assert_eq!(
        commands
            .iter()
            .map(|command| command.command.as_str())
            .collect::<Vec<_>>(),
        ["bundleping", "bundleplace", "bundleecho"]
    );
    for (file, expected) in [
        ("duplicate_commands.jar", "comando /bundleping duplicado"),
        ("effectful_commands.jar", "bytecode @"),
    ] {
        let error = prepare_fabric_commands(&root.join(file), cache.path())
            .err()
            .unwrap();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
    }
    for cached in [false, true] {
        let commands = prepare_fabric_commands(&jar, cache.path()).unwrap();
        let [ping, place, echo] = commands.as_slice() else {
            panic!("expected three commands")
        };
        assert!(
            commands
                .iter()
                .all(|command| command.cache_hit == cached && command.module == ping.module)
        );
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 1);
        assert_eq!(
            ping.run(&[]).unwrap(),
            FabricEffect::Message {
                message: Cow::Borrowed("Bundle-online"),
                result: 11,
            }
        );
        assert_eq!(
            place.identity.permission,
            super::fabric_command::CommandPermission::Level(2)
        );
        assert_eq!(place.identity.block.as_deref(), Some("emerald_block"));
        assert_eq!(
            place.run(&[141]).unwrap(),
            FabricEffect::SetBlock([8, 141, 8])
        );
        assert!(place.run(&[156]).is_err());
        assert_eq!(
            echo.run(&[i32::MIN]).unwrap(),
            FabricEffect::Message {
                message: Cow::Owned("Bundle=-2147483648".into()),
                result: i32::MIN,
            }
        );
    }
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_brigadier_tree_callbacks_from_one_jar() {
    use super::fabric_command::{FabricEffect, prepare_fabric_commands};

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    for (jar, expected) in [
        ("duplicate_siblings", "rama \"info\" duplicada"),
        ("duplicate_callback", "callback duplicado"),
        ("dead_branch", "rama sin callback"),
        (
            "sibling_arguments",
            "argumentos hermanos fuera del contrato",
        ),
        ("foreign_argument", "fuera del perfil de enteros"),
    ] {
        let error = prepare_fabric_commands(&root.join(format!("{jar}.jar")), cache.path())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(expected), "{jar}: {error}");
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
    }
    for cached in [false, true] {
        let commands =
            prepare_fabric_commands(&root.join("command_tree.jar"), cache.path()).unwrap();
        let [home, info, outer, inner, place] = commands.as_slice() else {
            panic!("expected five executable nodes")
        };
        assert!(commands.iter().all(|command| {
            command.cache_hit == cached
                && command.module == home.module
                && command.identity.command == "branchtree"
        }));
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 1);
        assert!(home.identity.path.is_empty());
        assert_eq!(info.identity.path[0].node.name(), "info");
        assert_eq!(info.identity.path[0].permission, None);
        assert_eq!(place.identity.path[0].node.name(), "place");
        assert_eq!(
            place.identity.path[0].permission,
            Some(super::fabric_command::CommandPermission::Level(2))
        );
        for (command, arguments, text, expected) in [
            (home, &[][..], "Tree-ready", 17),
            (info, &[][..], "Tree-info", 4),
            (outer, &[-2][..], "Outer=-2", -2),
            (inner, &[-2, 3][..], "Tree=-17", -17),
        ] {
            let FabricEffect::Message { message, result } = command.run(arguments).unwrap() else {
                panic!("expected command feedback")
            };
            assert_eq!((&*message, result), (text, expected));
        }
        assert_eq!(
            place.run(&[151]).unwrap(),
            FabricEffect::SetBlock([8, 151, 8])
        );
        assert!(info.run(&[151]).is_err());
        assert!(inner.run(&[-2]).is_err());
        assert!(place.run(&[156]).is_err());
    }
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_common_and_dedicated_entrypoints_in_one_module() {
    use super::fabric_command::{FabricEffect, prepare_fabric_commands};
    use std::borrow::Cow;

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    for (jar, diagnostic) in [
        ("split_duplicate", "comando /commonentry duplicado"),
        ("split_bad_class", "split/Client: clase de entrada"),
        ("split_unknown", "entrypoints.custom"),
        ("split_server_mixin", "server.mixins.json"),
    ] {
        let error = prepare_fabric_commands(&root.join(format!("{jar}.jar")), cache.path())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(diagnostic), "{jar}: {error}");
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
    }
    for warm in [false, true] {
        let commands =
            prepare_fabric_commands(&root.join("split_entries.jar"), cache.path()).unwrap();
        assert_eq!(commands.len(), 3);
        for (command, (name, message, result)) in commands.iter().zip([
            ("commonentry", "Entry:Common", 21),
            ("extraentry", "Entry:CommonExtra", 22),
            ("dedicatedentry", "Entry:Dedicated", 23),
        ]) {
            assert_eq!(command.identity.command, name);
            assert_eq!(command.module, commands[0].module);
            assert_eq!(command.cache_hit, warm);
            assert_eq!(
                command.run(&[]).unwrap(),
                FabricEffect::Message {
                    message: Cow::Borrowed(message),
                    result,
                }
            );
        }
    }
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_bound_callbacks_without_reading_the_receiver() {
    use super::fabric_command::{FabricEffect, prepare_fabric_command};

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    for warm in [false, true] {
        let prepared =
            prepare_fabric_command(&root.join("bound_commands.jar"), cache.path()).unwrap();
        assert_eq!(prepared.cache_hit, warm);
        assert_eq!(prepared.identity.command, "boundvalue");
        let FabricEffect::Message { message, result } = prepared.run(&[-6]).unwrap() else {
            panic!("expected command feedback");
        };
        assert_eq!((&*message, result), ("Bound=-12", -2));
    }
    let rejected = tempfile::tempdir().unwrap();
    let error = prepare_fabric_command(&root.join("receiver_command.jar"), rejected.path())
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("receptor") && error.contains("bytecode @"),
        "{error}"
    );
    assert_eq!(fs::read_dir(rejected.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn follows_registration_helpers_with_the_original_dispatcher() {
    use super::fabric_command::{FabricEffect, prepare_fabric_commands};

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    for warm in [false, true] {
        let prepared =
            prepare_fabric_commands(&root.join("forwarded_commands.jar"), cache.path()).unwrap();
        let [info, bound] = prepared.as_slice() else {
            panic!("expected one command per helper");
        };
        assert!(prepared.iter().all(|command| command.cache_hit == warm));
        assert_eq!(info.identity.command, "forwardinfo");
        assert_eq!(bound.identity.command, "boundvalue");
        assert_eq!(info.module, bound.module);
        assert_eq!(
            info.run(&[]).unwrap(),
            FabricEffect::Message {
                message: "Forwarded".into(),
                result: 7
            }
        );
        let FabricEffect::Message { message, result } = bound.run(&[-6]).unwrap() else {
            panic!("expected command feedback");
        };
        assert_eq!((&*message, result), ("Bound=-12", -2));
    }
    let rejected = tempfile::tempdir().unwrap();
    for (jar, expected) in [
        ("foreign_dispatcher", "bytecode @0"),
        ("forward_cycle", "límite de llamadas de inicialización"),
    ] {
        let error = prepare_fabric_commands(&root.join(format!("{jar}.jar")), rejected.path())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(expected), "{jar}: {error}");
        assert_eq!(fs::read_dir(rejected.path()).unwrap().count(), 0);
    }
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_a_guard_using_the_operator_list_and_console_fallback() {
    use super::fabric_command::{CommandPermission, FabricEffect, prepare_fabric_command};
    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let guard = prepare_fabric_command(&root.join("operator_guard.jar"), cache.path()).unwrap();
    assert_eq!(guard.identity.command, "operatoronly");
    assert_eq!(
        guard.identity.permission,
        CommandPermission::Operator {
            allow_non_player: true
        }
    );
    let deny =
        prepare_fabric_command(&root.join("operator_deny_console.jar"), cache.path()).unwrap();
    assert_eq!(
        deny.identity.permission,
        CommandPermission::Operator {
            allow_non_player: false
        }
    );
    assert_eq!(
        guard.run(&[]).unwrap(),
        FabricEffect::Message {
            message: "Operator accepted".into(),
            result: 11
        }
    );
    let rejected = tempfile::tempdir().unwrap();
    let error = prepare_fabric_command(&root.join("operator_inverted.jar"), rejected.path())
        .err()
        .unwrap()
        .to_string();
    assert!(
        error.contains("bytecode @6") && error.contains("predicado de permisos"),
        "{error}"
    );
    assert_eq!(fs::read_dir(rejected.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_COMMAND_FIXTURES to the output of fabric_commands.py"]
fn compiles_command_registration_from_static_jar_helpers() {
    use super::fabric_command::{FabricEffect, prepare_fabric_command};
    use std::borrow::Cow;

    let root = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_COMMAND_FIXTURES").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let jar = root.join("delegated_commands.jar");
    for warm in [false, true] {
        let prepared = prepare_fabric_command(&jar, cache.path()).unwrap();
        assert_eq!(prepared.cache_hit, warm);
        assert_eq!(prepared.identity.command, "delegatedinfo");
        assert_eq!(
            prepared.run(&[]).unwrap(),
            FabricEffect::Message {
                message: Cow::Borrowed("Helper ready"),
                result: 29,
            }
        );
    }
    for (case, expected) in [
        ("delegated_effects", "shared/Registrar.install"),
        ("delegated_cycle", "límite de llamadas"),
        ("delegated_clinit", "shared/Registrar: clase auxiliar"),
        ("delegated_missing", "shared/Registrar.class"),
    ] {
        let error = prepare_fabric_command(&root.join(format!("{case}.jar")), cache.path())
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(expected), "{case}: {error}");
        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 1);
    }
}

#[test]
#[ignore = "set PUMPKIN_AOT_FORGE_RANDOM_ITEM_JAR to the original Random Items Command Forge 1.1 JAR"]
fn forge_random_item_draws_match_java_random() {
    use super::random_item::{JavaRandom, prepare_random_item};

    let jar = PathBuf::from(std::env::var_os("PUMPKIN_AOT_FORGE_RANDOM_ITEM_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let cold = prepare_random_item(&jar, cache.path()).unwrap();
    assert!(!cold.cache_hit);
    let warm = prepare_random_item(&jar, cache.path()).unwrap();
    assert!(warm.cache_hit);
    assert_eq!(cold.module, warm.module);
    for module in [cold, warm] {
        let mut random = JavaRandom::seeded(20261119);
        let limits = [1, 16, 64, 0, 99];
        let draws = module.draw(&mut random, &limits, 10, 64).unwrap();
        assert_eq!(
            draws,
            [
                [0, 1],
                [4, 15],
                [0, 1],
                [2, 39],
                [4, 42],
                [0, 1],
                [4, 57],
                [0, 1],
                [4, 7],
                [1, 12]
            ]
        );
        let draws = module.draw(&mut random, &limits, 10, 1).unwrap();
        assert_eq!(
            draws,
            [
                [4, 1],
                [0, 1],
                [1, 1],
                [3, 1],
                [1, 1],
                [0, 1],
                [3, 1],
                [2, 1],
                [3, 1],
                [3, 1]
            ]
        );
        // The first 31-bit sample does not fit nextInt(3)'s rejection threshold.
        let mut rejection = JavaRandom::seeded(186643064605892);
        assert_eq!(
            module.draw(&mut rejection, &[64; 3], 5, 64).unwrap(),
            [[2, 38], [0, 16], [1, 43], [0, 16], [2, 14]]
        );
        assert!(module.draw(&mut random, &[], 1, 64).unwrap().is_empty());
        assert!(module.draw(&mut random, &limits, 28, 1).is_err());
        assert!(module.draw(&mut random, &limits, 1, 65).is_err());
        assert!(module.draw(&mut random, &limits, 0, 1).is_err());
        assert!(module.draw(&mut random, &limits, 1, 0).is_err());
    }
}
#[test]
#[ignore = "set PUMPKIN_FABRIC_FLIGHT_JAR to Saro's Easy Fly Fabric 26.3 1.0.2"]
fn compiles_published_fabric_flight_commands() {
    use super::fabric_command::{CommandNode, CommandPermission, FlightEffect, FlightTarget};
    let jar = PathBuf::from(std::env::var_os("PUMPKIN_FABRIC_FLIGHT_JAR").unwrap());
    let cache = tempfile::tempdir().unwrap();
    let modules = super::fabric_command::prepare_fabric_commands(&jar, cache.path()).unwrap();
    let [root, target] = modules.as_slice() else {
        panic!("expected the self and named-player flight paths");
    };
    assert_eq!(root.identity.command, "fly");
    assert!(root.identity.path.is_empty());
    assert_eq!(root.identity.flight, Some(FlightTarget::Source));
    assert_eq!(
        root.identity.permission,
        CommandPermission::Operator {
            allow_non_player: true
        }
    );
    assert_eq!(
        target.identity.flight,
        Some(FlightTarget::Named("target".into()))
    );
    assert!(
        matches!(&target.identity.path[0].node, CommandNode::Text { name, suggest_players: true } if name == "target")
    );
    assert_eq!(root.module, target.module);
    assert!(!root.cache_hit);
    let warm = super::fabric_command::prepare_fabric_commands(&jar, cache.path()).unwrap();
    assert!(warm.iter().all(|command| command.cache_hit));
    for commands in [&modules, &warm] {
        for command in commands {
            for (before, label) in [(false, "enabled"), (true, "disabled")] {
                assert_eq!(
                    command.run_flight(Some(("Second_Player", before))).unwrap(),
                    FlightEffect::Change {
                        allow_flying: !before,
                        message: format!("Flight {label} for Second_Player"),
                        result: 1,
                        broadcast: true,
                    }
                );
            }
        }
        assert!(commands[0].run_flight(None).is_err());
        assert_eq!(
            commands[1].run_flight(None).unwrap(),
            FlightEffect::Missing {
                message: "Player not found",
                result: 0
            }
        );
    }

    const CLASS: &str = "de/sarocesch/SarosEasyFly.class";
    let mut archive = zip::ZipArchive::new(fs::File::open(jar).unwrap()).unwrap();
    let metadata = read_zip_file(&mut archive, "fabric.mod.json");
    let mut class = read_zip_file(&mut archive, CLASS);
    let recipe = b"Flight \x01 for \x01";
    let offset = class
        .windows(recipe.len())
        .position(|bytes| bytes == recipe)
        .unwrap();
    class[offset..offset + recipe.len()].copy_from_slice(b"Airway \x01 for \x01");
    let changed = cache.path().join("changed-flight.jar");
    write_plugin(&changed, &[("fabric.mod.json", &metadata), (CLASS, &class)]);
    let changed = super::fabric_command::prepare_fabric_commands(&changed, cache.path()).unwrap();
    assert!(!changed[0].cache_hit);
    assert_eq!(
        changed[0].run_flight(Some(("Pilot", false))).unwrap(),
        FlightEffect::Change {
            allow_flying: true,
            message: "Airway enabled for Pilot".into(),
            result: 1,
            broadcast: true,
        }
    );
    let permission = b"\0\x06mayfly";
    let offset = class
        .windows(permission.len())
        .position(|bytes| bytes == permission)
        .unwrap();
    class[offset..offset + permission.len()].copy_from_slice(b"\0\x06mayrun");
    let invalid = cache.path().join("unsupported-ability.jar");
    write_plugin(&invalid, &[("fabric.mod.json", &metadata), (CLASS, &class)]);
    let rejected = tempfile::tempdir().unwrap();
    let error = super::fabric_command::prepare_fabric_commands(&invalid, rejected.path())
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .contains("capacidades de vuelo fuera del contrato"),
        "{error}"
    );
    assert_eq!(fs::read_dir(rejected.path()).unwrap().count(), 0);
}

#[test]
#[ignore = "set PUMPKIN_FABRIC_PLAYTIME_JAR to Simple Playtime Command 1.1.0+mc26.3"]
fn compiles_published_fabric_statistic_command() {
    use super::fabric_command::{FabricEffect, FabricStatistic, prepare_fabric_command};
    use std::borrow::Cow;

    let jar = std::env::var_os("PUMPKIN_FABRIC_PLAYTIME_JAR").unwrap();
    let jar = Path::new(&jar);
    let cache = tempfile::tempdir().unwrap();
    let cold = prepare_fabric_command(jar, cache.path()).unwrap();
    let warm = prepare_fabric_command(jar, cache.path()).unwrap();
    assert!(!cold.cache_hit && warm.cache_hit);
    for module in [cold, warm] {
        assert_eq!(module.identity.command, "playtime");
        assert_eq!(module.identity.statistic, Some(FabricStatistic::PlayTime));
        assert!(!module.broadcasts_statistic_feedback());
        assert!(module.run(&[]).is_err());
        for (ticks, time) in [
            (0, "00:00"),
            (1199, "00:00"),
            (1200, "00:01"),
            (71_999, "00:59"),
            (72_000, "01:00"),
            (-1200, "00:-1"),
            (i32::MAX, "29826:09"),
        ] {
            assert_eq!(
                module.run_statistic(ticks).unwrap(),
                FabricEffect::Message {
                    message: Cow::Owned(format!("Playtime: {time}")),
                    result: 1,
                }
            );
        }
    }
    const CLASS: &str = "net/tsche/playtime/PlaytimeMod.class";
    let rebuild = |name: &str, divisor: i64| {
        let path = cache.path().join(name);
        let mut original = zip::ZipArchive::new(fs::File::open(jar).unwrap()).unwrap();
        let metadata = bytecode::read_entry(&mut original, "fabric.mod.json", 128 * 1024).unwrap();
        let mut class = bytecode::read_entry(&mut original, CLASS, 64 * 1024).unwrap();
        let old = [5]
            .into_iter()
            .chain(3600_i64.to_be_bytes())
            .collect::<Vec<_>>();
        let positions = class
            .windows(old.len())
            .enumerate()
            .filter_map(|(index, value)| (value == old).then_some(index))
            .collect::<Vec<_>>();
        let [offset] = positions[..] else {
            panic!("expected one CONSTANT_Long for 3600")
        };
        class[offset + 1..offset + 9].copy_from_slice(&divisor.to_be_bytes());
        let mut writer = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (name, bytes) in [("fabric.mod.json", metadata), (CLASS, class)] {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(&bytes).unwrap();
        }
        writer.finish().unwrap();
        path
    };
    let changed = rebuild("changed.jar", 1800);
    let module = prepare_fabric_command(&changed, cache.path()).unwrap();
    assert!(!module.cache_hit);
    assert_eq!(
        module.run_statistic(36_000).unwrap(),
        FabricEffect::Message {
            message: Cow::Borrowed("Playtime: 01:00"),
            result: 1,
        }
    );
    let invalid = rebuild("invalid.jar", 0);
    let error = prepare_fabric_command(&invalid, cache.path())
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("bytecode @39")
            && error.to_string().contains("divisor positivo")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn general_module_cache_follows_every_input() {
    let scratch = tempfile::tempdir().unwrap();
    let write_jar = |name: &str, entries: &[(&str, &[u8])]| {
        let path = scratch.path().join(name);
        let mut archive = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        for (entry, bytes) in entries {
            archive
                .start_file(*entry, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(bytes).unwrap();
        }
        archive.finish().unwrap();
        path
    };
    let enum_class: &[u8] = include_bytes!("jdk/Enum.class");
    let record_class: &[u8] = include_bytes!("jdk/Record.class");
    let app = write_jar("app.jar", &[("java/lang/Enum.class", enum_class)]);
    let library = write_jar("lib.jar", &[("java/lang/Record.class", record_class)]);
    let cache = scratch.path().join("cache");
    // As the server's own program compiles it apart: the server finds it made.
    let apart = scratch.path().join("apart");
    super::compile_from_args(["jar".into(), apart.clone().into(), app.clone().into()].into_iter()).unwrap();
    assert!(super::general_cached(&app, &apart, &[]).unwrap().1);
    let (first, reused) = super::general_cached(&app, &cache, &[]).unwrap();
    assert!(!reused && first.join("module.so").is_file());
    assert_eq!(
        super::general_cached(&app, &cache, &[]).unwrap(),
        (first.clone(), true)
    );
    // A library, a changed JAR and other options each give another module.
    let (with_library, reused) = super::general_cached(&app, &cache, &[&library]).unwrap();
    assert!(!reused && with_library != first);
    let changed = write_jar(
        "app.jar",
        &[("java/lang/Enum.class", enum_class), ("extra.txt", b"x")],
    );
    let (after_change, reused) = super::general_cached(&changed, &cache, &[]).unwrap();
    assert!(!reused && after_change != first);
    let options = super::general::LINK_OPTIONS;
    assert_ne!(
        super::general_identity(&[&changed], &options).unwrap(),
        super::general_identity(&[&changed], &options[..4]).unwrap()
    );
    // No partial directory is left behind.
    assert!(fs::read_dir(&cache).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("partial")
    }));
}
