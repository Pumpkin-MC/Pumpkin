use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionError {
    OutOfBounds,
    InvalidBounds,
    InvalidStateCount,
    InvalidBlockEntityIndices,
    IncompatibleBounds,
    TooManyChanges,
    DuplicateIndex,
    InvalidBatchResult,
}

impl fmt::Display for RegionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfBounds => f.write_str("Position outside region bounds"),
            Self::InvalidBounds => f.write_str("Invalid region bounds"),
            Self::InvalidStateCount => f.write_str("Invalid state count"),
            Self::InvalidBlockEntityIndices => f.write_str("Invalid block entity indices"),
            Self::IncompatibleBounds => f.write_str("Incompatible bounds"),
            Self::TooManyChanges => f.write_str("Too many changes"),
            Self::DuplicateIndex => f.write_str("Duplicate index"),
            Self::InvalidBatchResult => f.write_str("Invalid batch result"),
        }
    }
}

impl std::error::Error for RegionError {}
