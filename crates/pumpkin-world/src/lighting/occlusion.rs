//! Shape occlusion. Vanilla `LightEngine.shapeOccludes`.
//!
//! Opacity stops most blocks. Stairs/slabs/farmland/… stop light where the two faces that
//! meet between two cells cover that face together, even at opacity 0.

use pumpkin_data::block_properties::COLLISION_SHAPES;
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_util::math::boundingbox::BoundingBox;
use std::sync::LazyLock;

pub const fn uses_shape_for_light_occlusion(state: &BlockState) -> bool {
    state.can_occlude() && state.use_shape_for_light_occlusion()
}

/// A face shape on a 16x16 grid, one bit per cell, sampled at the cell centres.
type FaceMask = [u64; 4];
const FULL_MASK: FaceMask = [u64::MAX; 4];

/// Per state: bits 0..6 full faces, bits 8..14 partially covered faces. The hot path only
/// needs these two bytes; the partial shapes themselves sit in [`FaceTable::partial`].
#[derive(Clone, Copy, Default)]
struct Faces(u16);

impl Faces {
    const fn full(self, face: BlockDirection) -> bool {
        self.0 & (1 << face as u16) != 0
    }

    const fn partial(self, face: BlockDirection) -> bool {
        self.0 & (1 << (face as u16 + 8)) != 0
    }
}

struct FaceTable {
    faces: Box<[Faces]>,
    /// Per state and face, the index into `masks` of a partial face.
    partial: Box<[[u16; 6]]>,
    /// The distinct partial face shapes, a few dozen in vanilla.
    masks: Vec<FaceMask>,
}

/// Vanilla `getOcclusionShape`: the outline shape, except where a block class overrides it.
fn occlusion_boxes(state: &BlockState) -> impl Iterator<Item = &'static BoundingBox> {
    let block = Block::from_state_id(state.id);
    // `LecternBlock` and `SculkShriekerBlock` override `getOcclusionShape` with their
    // collision shape.
    let shapes = if block == &Block::LECTERN || block == &Block::SCULK_SHRIEKER {
        state.collision_shapes
    } else {
        state.outline_shapes
    };
    shapes.iter().map(|&id| &COLLISION_SHAPES[id as usize])
}

/// Vanilla `VoxelShape.getFaceShape`: the slice of the shape that lies on `face`.
fn face_mask(state: &BlockState, face: BlockDirection) -> FaceMask {
    let axis = match face {
        BlockDirection::Down | BlockDirection::Up => 1,
        BlockDirection::North | BlockDirection::South => 2,
        BlockDirection::West | BlockDirection::East => 0,
    };
    let positive = matches!(
        face,
        BlockDirection::Up | BlockDirection::South | BlockDirection::East
    );
    // The two axes of the face plane, in a fixed order so opposite faces line up.
    let (u_axis, v_axis) = match axis {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let coord = |v: &pumpkin_util::math::vector3::Vector3<f64>, axis: usize| match axis {
        0 => v.x,
        1 => v.y,
        _ => v.z,
    };

    let mut mask = [0u64; 4];
    for shape in occlusion_boxes(state) {
        let touches = if positive {
            coord(&shape.max, axis) > 0.999_999_9
        } else {
            coord(&shape.min, axis) < 1.0e-7
        };
        if !touches {
            continue;
        }
        for u in 0..16 {
            let cu = (f64::from(u) + 0.5) / 16.0;
            if cu < coord(&shape.min, u_axis) || cu > coord(&shape.max, u_axis) {
                continue;
            }
            for v in 0..16 {
                let cv = (f64::from(v) + 0.5) / 16.0;
                if cv < coord(&shape.min, v_axis) || cv > coord(&shape.max, v_axis) {
                    continue;
                }
                let bit = (u * 16 + v) as usize;
                mask[bit / 64] |= 1 << (bit % 64);
            }
        }
    }
    mask
}

static FACE_TABLE: LazyLock<FaceTable> = LazyLock::new(|| {
    let count = BlockStateId::COUNT as usize;
    let mut faces = vec![Faces::default(); count].into_boxed_slice();
    let mut partial = vec![[0u16; 6]; count].into_boxed_slice();
    let mut masks: Vec<FaceMask> = Vec::new();
    for raw in 0..count {
        let Some(state_id) = BlockStateId::new(raw as u16) else {
            continue;
        };
        let state = BlockState::from_id(state_id);
        if !uses_shape_for_light_occlusion(state) {
            continue;
        }
        for face in BlockDirection::all() {
            let mask = face_mask(state, face);
            if mask == FULL_MASK {
                faces[raw].0 |= 1 << face as u16;
            } else if mask != [0; 4] {
                faces[raw].0 |= 1 << (face as u16 + 8);
                let index = masks.iter().position(|m| *m == mask).unwrap_or_else(|| {
                    masks.push(mask);
                    masks.len() - 1
                });
                partial[raw][face as usize] = index as u16;
            }
        }
    }
    FaceTable {
        faces,
        partial,
        masks,
    }
});

#[inline]
fn faces_of(state_id: BlockStateId) -> Faces {
    FACE_TABLE
        .faces
        .get(state_id.as_u16() as usize)
        .copied()
        .unwrap_or_default()
}

/// Whether `face` of `state_id` alone covers the whole face.
#[inline]
#[must_use]
pub fn face_occludes(state_id: BlockStateId, face: BlockDirection) -> bool {
    faces_of(state_id).full(face)
}

/// Whether any face of `state_id` can take part in occluding light.
#[inline]
#[must_use]
pub fn has_occluding_face(state_id: BlockStateId) -> bool {
    faces_of(state_id).0 != 0
}

/// Vanilla `shapeOccludes` -> `Shapes.faceShapeOccludes`: the face light leaves through and
/// the opposite face it enters through cover the whole face together.
#[inline]
#[must_use]
pub fn shape_occludes(from: BlockStateId, to: BlockStateId, dir: BlockDirection) -> bool {
    if from == BlockStateId::AIR && to == BlockStateId::AIR {
        return false;
    }
    let entered = dir.opposite();
    let (from_faces, to_faces) = (faces_of(from), faces_of(to));
    if from_faces.full(dir) || to_faces.full(entered) {
        return true;
    }
    if !(from_faces.partial(dir) && to_faces.partial(entered)) {
        return false;
    }
    let table = &*FACE_TABLE;
    let leaving = table.masks[table.partial[from.as_u16() as usize][dir as usize] as usize];
    let entering = table.masks[table.partial[to.as_u16() as usize][entered as usize] as usize];
    leaving.iter().zip(entering).all(|(a, b)| a | b == u64::MAX)
}

/// Whether sky light coming down out of `above` cannot reach `state` undimmed.
#[inline]
#[must_use]
pub fn blocks_sky_into(above: BlockStateId, state: BlockStateId) -> bool {
    crate::lighting::opacity_of(state) > 0 || shape_occludes(above, state, BlockDirection::Down)
}

/// Highest cell from `top_y` down to `bottom_y` that direct sky does not reach, or
/// `bottom_y - 1` when it reaches all of them. The cell above `top_y` must be open.
pub fn sky_ceiling(
    top_y: i32,
    bottom_y: i32,
    mut state_at: impl FnMut(i32) -> BlockStateId,
) -> i32 {
    let mut above = BlockStateId::AIR;
    for y in (bottom_y..=top_y).rev() {
        let state = state_at(y);
        if blocks_sky_into(above, state) {
            return y;
        }
        above = state;
    }
    bottom_y - 1
}

#[cfg(test)]
mod tests {
    use super::shape_occludes;
    use pumpkin_data::block_properties::SlabType;
    use pumpkin_data::{Block, BlockDirection, BlockStateId, Property};

    fn slab(kind: SlabType) -> BlockStateId {
        Block::OAK_SLAB
            .from_properties(&[Property::SlabType(kind), Property::Waterlogged(false)])
            .to_state_id(&Block::OAK_SLAB)
    }

    /// Vanilla `Shapes.faceShapeOccludes` joins both faces: a bottom and a top slab side by
    /// side cover the shared face together, though neither covers it alone.
    #[test]
    fn two_half_faces_that_cover_the_face_together_occlude() {
        let bottom = slab(SlabType::Bottom);
        let top = slab(SlabType::Top);
        assert!(shape_occludes(bottom, top, BlockDirection::East));
        assert!(!shape_occludes(bottom, bottom, BlockDirection::East));
        assert!(!shape_occludes(
            bottom,
            Block::AIR.default_state.id,
            BlockDirection::East
        ));
    }
}
