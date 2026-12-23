//! Vanilla `LevelDatDifficultyFix` (data version 4771).

use pumpkin_nbt::compound::NbtCompound;

use crate::{DataFixType, FixContext};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Level {
        return;
    }

    let difficulty_num = nbt.get_numeric_int("Difficulty").unwrap_or(2);
    let difficulty_name = match difficulty_num {
        0 => "peaceful",
        1 => "easy",
        3 => "hard",
        _ => "normal",
    };
    let hardcore = nbt.get_bool("hardcore").unwrap_or(false);
    let locked = nbt.get_bool("DifficultyLocked").unwrap_or(false);

    let mut settings = NbtCompound::new();
    settings.put_string("difficulty", difficulty_name.to_string());
    settings.put_bool("hardcore", hardcore);
    settings.put_bool("locked", locked);

    nbt.child_tags.remove("Difficulty");
    nbt.child_tags.remove("hardcore");
    nbt.child_tags.remove("DifficultyLocked");
    nbt.put_compound("difficulty_settings", settings);
}
