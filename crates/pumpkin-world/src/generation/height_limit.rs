use crate::ProtoChunk;

use super::section_coords;

pub trait HeightLimitView {
    fn height(&self) -> u16;

    fn bottom_y(&self) -> i32;

    fn top_y(&self) -> i32 {
        self.bottom_y() + i32::from(self.height())
    }

    fn vertical_section_count(&self) -> u16 {
        (self.top_section_coord() - self.bottom_section_coord()) as u16
    }

    fn bottom_section_coord(&self) -> i32 {
        section_coords::block_to_section(self.bottom_y())
    }

    fn top_section_coord(&self) -> i32 {
        section_coords::block_to_section(self.top_y() - 1) + 1
    }

    fn out_of_height(&self, height: i16) -> bool {
        i32::from(height) < self.bottom_y() || i32::from(height) >= self.top_y()
    }

    fn section_index(&self, y: i32) -> usize {
        self.section_coord_to_index(section_coords::block_to_section(y))
    }

    fn section_coord_to_index(&self, coord: i32) -> usize {
        (coord - self.bottom_section_coord()) as usize
    }

    fn section_index_to_coord(&self, index: usize) -> i32 {
        index as i32 + self.bottom_section_coord()
    }
}

impl HeightLimitView for ProtoChunk {
    fn height(&self) -> u16 {
        self.height()
    }

    fn bottom_y(&self) -> i32 {
        self.bottom_y()
    }
}
