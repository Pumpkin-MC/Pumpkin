mod credits;
mod join;
mod join_bedrock;
mod join_java;
mod list;
pub(super) mod player_touch;
mod respawn;
mod view;

use pumpkin_data::dimension::Dimension;

pub const fn bedrock_dimension_id(dimension: &Dimension) -> i32 {
    match dimension.minecraft_name.as_bytes() {
        b"minecraft:the_nether" => 1,
        b"minecraft:the_end" => 2,
        _ => 0,
    }
}
