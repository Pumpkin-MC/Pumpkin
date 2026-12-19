//! Vanilla `DayTimeToClockFix` (data version 4766).

use pumpkin_nbt::compound::NbtCompound;

use crate::{DataFixType, FixContext};

pub fn apply(fix_type: DataFixType, nbt: &mut NbtCompound, _ctx: &FixContext<'_>) {
    if fix_type != DataFixType::Level {
        return;
    }

    let game_time = nbt.get_long("Time").unwrap_or(0);
    let day_time = nbt.get_long("DayTime").unwrap_or(game_time);
    nbt.child_tags.remove("DayTime");

    let mut overworld_clock = NbtCompound::new();
    overworld_clock.put_long("total_ticks", day_time);
    overworld_clock.put_bool("paused", false);

    let mut clocks = NbtCompound::new();
    clocks.put_compound("minecraft:overworld", overworld_clock);
    nbt.put_compound("world_clocks", clocks);
}
