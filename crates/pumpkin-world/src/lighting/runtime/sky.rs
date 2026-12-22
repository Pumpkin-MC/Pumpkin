//! Sky light. Vanilla `SkyLightEngine`, plus the cut-height shortcut for the open-sky test.

use super::{DynamicLightEngine, Increase};
use crate::chunk::ChunkHeightmapType;
use crate::chunk::palette::BlockPalette;
use crate::lighting::chunk_access::ChunkCursor;
use crate::lighting::occlusion;
use crate::lighting::provider::{LightProvider, SkyLightProvider};
use crate::lighting::sky_light_height::{SkyLightHeight, SkyLightHeightMigration, SkyLightTier};
use pumpkin_data::{BlockDirection, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;

impl DynamicLightEngine {
    /// Open sky above `pos`, which holds `state`. Scan only to `WorldSurface` (air above it).
    fn has_open_sky_above(cursor: &mut ChunkCursor, pos: &BlockPos, state: BlockStateId) -> bool {
        let Some(chunk) = cursor.chunk_for(pos) else {
            return false;
        };
        let min_y = chunk.section.min_y;
        let (_, relative) = pos.chunk_and_chunk_relative_position();
        let (local_x, local_z) = (relative.x as usize, relative.z as usize);

        let surface = {
            let heightmap = chunk
                .heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            heightmap
                .get_with_height(
                    ChunkHeightmapType::WorldSurface,
                    relative.x,
                    relative.z,
                    min_y,
                    (chunk.section.count * 16) as u32,
                )
                .min(min_y + SkyLightHeight::chunk_height(chunk) - 1)
        };

        // Every block above has to let the sky through, and so does the face `pos` shares
        // with the cell above it. `pos`'s own opacity dims the light but leaves it direct.
        chunk.section.with_blocks(|sections| {
            let mut above = BlockStateId::AIR;
            for y in ((pos.0.y + 1)..=surface).rev() {
                let rel_y = (y - min_y) as usize;
                let block = sections
                    .get(rel_y / BlockPalette::SIZE)
                    .map_or(BlockStateId::AIR, |section| {
                        section.get(local_x, rel_y % BlockPalette::SIZE, local_z)
                    });
                if occlusion::blocks_sky_into(above, block) {
                    return false;
                }
                above = block;
            }
            !occlusion::shape_occludes(above, state, BlockDirection::Down)
        })
    }

    /// 3-Tier culling for the open-sky question, backed by the cached per-chunk cut height.
    /// Only Tier 3 pays for [`Self::has_open_sky_above`]; the other two answer from 24 bits.
    pub(super) fn sky_tier(cursor: &mut ChunkCursor, pos: &BlockPos) -> SkyLightTier {
        let (chunk_pos, relative) = pos.chunk_and_chunk_relative_position();
        let Some((tier, height)) = cursor.chunk_at(chunk_pos).map(|chunk| {
            let height = SkyLightHeightMigration::get(chunk);
            let tier = height.tier(
                pos.0.y,
                relative.x,
                relative.z,
                chunk.section.min_y,
                SkyLightHeight::chunk_height(chunk),
            );
            (tier, height)
        }) else {
            return SkyLightTier::Unknown;
        };

        if tier == SkyLightTier::Unknown {
            return tier;
        }
        if Self::border_sides_agree(cursor, chunk_pos, relative.x, relative.z, height) {
            tier
        } else {
            SkyLightTier::Unknown
        }
    }

    /// Border AND. Unloaded neighbour = diverged. Edge columns only.
    fn border_sides_agree(
        cursor: &mut ChunkCursor,
        chunk_pos: Vector2<i32>,
        local_x: i32,
        local_z: i32,
        height: SkyLightHeight,
    ) -> bool {
        let neighbors = [
            (
                local_x == 0,
                Vector2::new(chunk_pos.x - 1, chunk_pos.y),
                15,
                local_z,
            ),
            (
                local_x == 15,
                Vector2::new(chunk_pos.x + 1, chunk_pos.y),
                0,
                local_z,
            ),
            (
                local_z == 0,
                Vector2::new(chunk_pos.x, chunk_pos.y - 1),
                local_x,
                15,
            ),
            (
                local_z == 15,
                Vector2::new(chunk_pos.x, chunk_pos.y + 1),
                local_x,
                0,
            ),
        ];

        for (on_edge, neighbor_pos, neighbor_x, neighbor_z) in neighbors {
            if !on_edge {
                continue;
            }
            let agrees = cursor.chunk_at(neighbor_pos).is_some_and(|neighbor| {
                height.border_uses_limit(
                    SkyLightHeightMigration::get(neighbor),
                    local_x,
                    local_z,
                    neighbor_x,
                    neighbor_z,
                )
            });
            if !agrees {
                return false;
            }
        }
        true
    }

    /// Re-check this column; flag the quadrant if the ceiling left the band.
    pub(super) fn refresh_sky_cut_after_change(cursor: &mut ChunkCursor, pos: &BlockPos) {
        let (chunk_pos, relative) = pos.chunk_and_chunk_relative_position();
        if let Some(chunk) = cursor.chunk_at(chunk_pos) {
            // A persisted value predates this change and has to be checked against it too
            let Some(height) = SkyLightHeightMigration::cached_or_persisted(chunk) else {
                return; // Never computed: the first compute will see this change anyway.
            };
            if !height.quadrant_uses_limit(relative.x, relative.z) {
                return; // Already diverged, nothing left to invalidate.
            }
            if !height.may_move_a_ceiling(
                pos.0.y,
                chunk.section.min_y,
                SkyLightHeight::chunk_height(chunk),
            ) {
                return;
            }

            let ceiling = SkyLightHeight::column_ceiling_at(chunk, relative.x, relative.z);
            if !height.ceiling_within_band(
                ceiling,
                chunk.section.min_y,
                SkyLightHeight::chunk_height(chunk),
            ) {
                SkyLightHeightMigration::mark_quadrant_diverged(chunk, relative.x, relative.z);
            }
        }
    }

    pub fn queue_sky_light_decrease(&self, pos: BlockPos, level: u8) {
        self.sky_decrease.push((pos, level));
    }

    /// Spreads the light already stored at `pos`.
    pub fn queue_sky_light_increase(&self, pos: BlockPos, level: u8) {
        self.sky_increase.push((
            pos,
            Increase {
                level,
                from_emission: false,
            },
        ));
    }

    pub(super) fn propagate_sky_light_increase(
        &self,
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        entry: Increase,
    ) {
        let Some((light_level, from_id)) = Self::increase_source(cursor, pos, entry, false) else {
            return;
        };
        Self::for_each_neighbor(cursor, pos, |chunk, cell, neighbor_pos, dir| {
            if let Some(new_light) =
                ChunkCursor::raise_light::<SkyLightProvider>(chunk, cell, from_id, dir, light_level)
                && new_light > 0
            {
                self.queue_sky_light_increase(neighbor_pos, new_light);
            }
        });
    }

    pub(super) fn propagate_sky_light_decrease(
        &self,
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        removed_light: u8,
    ) {
        Self::for_each_neighbor(cursor, pos, |chunk, cell, neighbor_pos, dir| {
            let lowered = ChunkCursor::lower_light::<SkyLightProvider, _>(
                chunk,
                cell,
                |neighbor_light, state_id| {
                    if occlusion::face_occludes(state_id, dir.opposite()) {
                        return (None, neighbor_light);
                    }
                    // What the removed source would have given this neighbour
                    let expected = SkyLightProvider::propagate_level(
                        removed_light,
                        crate::lighting::opacity_of(state_id),
                        dir,
                    );
                    if neighbor_light == expected || neighbor_light < removed_light {
                        return (Some(0), neighbor_light);
                    }
                    // At least as much light from another source: re-propagate from it
                    // to fill in the gap we left.
                    self.queue_sky_light_increase(neighbor_pos, neighbor_light);
                    (None, neighbor_light)
                },
            );
            // Only once the darkening landed (below `min_y` used to stay at sky=15 and loop).
            if let Some((neighbor_light, true)) = lowered {
                self.queue_sky_light_decrease(neighbor_pos, neighbor_light);
            }
        });
    }

    /// Vanilla `SkyLightEngine.checkNode`.
    pub(super) fn check_sky_node(
        &self,
        cursor: &mut ChunkCursor,
        pos: BlockPos,
        state: &'static pumpkin_data::BlockState,
    ) {
        // An unloaded chunk keeps the previous behaviour on purpose: dark, and void air
        // for the opacity.
        let current_light = cursor
            .resolve(&pos)
            .map_or(0, |(chunk, cell)| ChunkCursor::sky_light_at(chunk, cell));
        let opacity = state.opacity;

        // Calculate expected sky light
        let expected_light = if opacity == 15 || state.is_solid_render() {
            // Fully opaque block = no light
            0
        } else {
            // Check if there's open sky above, cheaply where the cut height can decide it
            let has_sky = match Self::sky_tier(cursor, &pos) {
                SkyLightTier::NoOpenSky => false,
                SkyLightTier::OpenSky => true,
                SkyLightTier::Unknown => Self::has_open_sky_above(cursor, &pos, state.id),
            };

            if has_sky {
                // Direct sunlight, reduced by opacity
                15u8.saturating_sub(opacity)
            } else {
                // No direct sky, take the brightest neighbour
                let mut best_light = 0;

                for dir in BlockDirection::all() {
                    let neighbor_pos = pos.offset(dir.to_offset());
                    let neighbor_light = cursor.sky_light(&neighbor_pos);
                    // The neighbour's light travels the opposite way, into this cell.
                    let potential =
                        SkyLightProvider::propagate_level(neighbor_light, opacity, dir.opposite());
                    if potential <= best_light {
                        continue;
                    }
                    let neighbor_state = cursor.block_state(&neighbor_pos).id;
                    if occlusion::shape_occludes(neighbor_state, state.id, dir.opposite()) {
                        continue;
                    }

                    best_light = potential;
                    if best_light == 15 {
                        break;
                    }
                }

                best_light
            }
        };

        // Update if needed
        if expected_light < current_light {
            // Light decreased
            cursor.set_sky_light(&pos, expected_light);
            self.queue_sky_light_decrease(pos, current_light);
        } else if expected_light > current_light {
            // Light increased
            cursor.set_sky_light(&pos, expected_light);
            self.queue_sky_light_increase(pos, expected_light);
        }

        if expected_light == current_light && expected_light > 0 {
            // An occluding face can cut off light this cell used to pass on
            if occlusion::has_occluding_face(state.id) {
                self.queue_sky_light_decrease(pos, current_light);
            }
            self.queue_sky_light_increase(pos, expected_light);
        }
    }
}
