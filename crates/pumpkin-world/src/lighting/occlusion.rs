//! Shape occlusion. Vanilla `LightEngine.shapeOccludes`.
//!
//! Opacity stops most blocks. Stairs/slabs/farmland/… stop light on a covered face even at opacity 0.

use pumpkin_data::{BlockDirection, BlockState, BlockStateId};
use std::sync::LazyLock;

pub const fn uses_shape_for_light_occlusion(state: &BlockState) -> bool {
    state.can_occlude() && state.use_shape_for_light_occlusion()
}

/// Bit per face, per state.
static OCCLUDING_FACES: LazyLock<Box<[u8]>> = LazyLock::new(|| {
    let mut faces = vec![0u8; BlockStateId::COUNT as usize].into_boxed_slice();
    for (raw, mask) in faces.iter_mut().enumerate() {
        let Some(state_id) = BlockStateId::new(raw as u16) else {
            continue;
        };
        let state = BlockState::from_id(state_id);
        if !uses_shape_for_light_occlusion(state) {
            continue;
        }
        for face in BlockDirection::all() {
            if state.is_side_solid(face) {
                *mask |= 1 << face as u8;
            }
        }
    }
    faces
});

#[inline]
#[must_use]
pub fn face_occludes(state_id: BlockStateId, face: BlockDirection) -> bool {
    OCCLUDING_FACES
        .get(state_id.as_u16() as usize)
        .is_some_and(|mask| mask & (1 << face as u8) != 0)
}

/// Whether any face of `state_id` occludes light.
#[inline]
#[must_use]
pub fn has_occluding_face(state_id: BlockStateId) -> bool {
    OCCLUDING_FACES
        .get(state_id.as_u16() as usize)
        .is_some_and(|mask| *mask != 0)
}

/// Highest cell a block at `y` keeps from direct sky: its own cell when light can't enter
/// it, the one below when light can't leave through its bottom face.
#[must_use]
pub fn sky_ceiling_of(state_id: BlockStateId, y: i32) -> Option<i32> {
    if crate::lighting::opacity_of(state_id) > 0 || face_occludes(state_id, BlockDirection::Up) {
        Some(y)
    } else if face_occludes(state_id, BlockDirection::Down) {
        Some(y - 1)
    } else {
        None
    }
}

/// Vanilla `shapeOccludes`: union of leaving face and entered opposite face.
#[inline]
#[must_use]
pub fn shape_occludes(from: BlockStateId, to: BlockStateId, dir: BlockDirection) -> bool {
    face_occludes(from, dir) || face_occludes(to, dir.opposite())
}
