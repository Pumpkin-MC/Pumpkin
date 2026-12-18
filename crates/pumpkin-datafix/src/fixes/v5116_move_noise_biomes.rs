//! Vanilla `MoveNoiseBiomesFix` (data version 5116).

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use crate::{DataFixType, FixContext, ensure_namespaced};

const STATUSES_WITHOUT_BIOMES: &[&str] = &[
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
];

const ALL_STATUSES: &[&str] = &[
    "minecraft:empty",
    "minecraft:structure_starts",
    "minecraft:structure_references",
    "minecraft:noise_biomes",
    "minecraft:biomes",
    "minecraft:terrain",
    "minecraft:features",
    "minecraft:initialize_light",
    "minecraft:light",
    "minecraft:spawn",
    "minecraft:full",
];

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Chunk {
        return;
    }

    if let Some(NbtTag::List(sections)) = nbt.child_tags.get_mut("sections") {
        for section in sections {
            if let NbtTag::Compound(section_compound) = section
                && let Some(biomes) = section_compound.child_tags.remove("biomes")
            {
                section_compound.put("noise_biomes", biomes);
            }
        }
    }

    if let Some(status_tag) = nbt.child_tags.remove("Status") {
        let renamed = match status_tag {
            NbtTag::String(s) if ensure_namespaced(&s) == "minecraft:biomes" => {
                NbtTag::String("minecraft:noise_biomes".into())
            }
            other => other,
        };
        nbt.put("status", renamed);
    }

    if let Some(below_zero) = nbt.child_tags.remove("below_zero_retrogen") {
        nbt.put("retrogen", below_zero);
    }

    let status = nbt.get_string("status").map_or_else(
        || "minecraft:empty".to_string(),
        |s| ensure_namespaced(s).into_owned(),
    );
    let needs_biomes_fixing = !STATUSES_WITHOUT_BIOMES.contains(&status.as_str());

    if let Some(NbtTag::Compound(mut retrogen)) = nbt.child_tags.remove("retrogen") {
        let target_status = retrogen.get_string("target_status").map_or_else(
            || "minecraft:empty".to_string(),
            |s| ensure_namespaced(s).into_owned(),
        );
        let statuses_to_rerun =
            collect_statuses_to_rerun(&status, &target_status, needs_biomes_fixing);
        if needs_biomes_fixing {
            nbt.put_string("status", "minecraft:noise_biomes".to_string());
        }
        retrogen.put_list(
            "statuses_to_rerun",
            statuses_to_rerun
                .into_iter()
                .map(|s| NbtTag::String(s.into()))
                .collect(),
        );
        retrogen.put_bool("has_below_zero_retrogen", true);
        nbt.put_compound("retrogen", retrogen);
    } else if needs_biomes_fixing {
        nbt.put_string("status", "minecraft:noise_biomes".to_string());
        let mut retrogen = NbtCompound::new();
        retrogen.put_list(
            "statuses_to_rerun",
            vec![NbtTag::String("minecraft:biomes".into())],
        );
        retrogen.put_string("target_status", status);
        nbt.put_compound("retrogen", retrogen);
    }
}

fn collect_statuses_to_rerun(
    status: &str,
    target_status: &str,
    always_include_biomes: bool,
) -> Vec<&'static str> {
    let mut statuses_to_rerun = Vec::new();
    let mut collect = false;

    for &rerun_status in ALL_STATUSES {
        if collect || (always_include_biomes && rerun_status == "minecraft:biomes") {
            statuses_to_rerun.push(rerun_status);
        }
        if rerun_status == target_status {
            break;
        }
        if rerun_status == status {
            collect = true;
        }
    }

    statuses_to_rerun
}
