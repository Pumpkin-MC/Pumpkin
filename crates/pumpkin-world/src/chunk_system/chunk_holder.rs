//! Keeps a chunk's place in the generation schedule while a worker uses it.
//!
//! A worker can read or modify the chunk while the scheduler holds on to the
//! [`ChunkHolder`]. If a ticket changes in the meantime, the scheduler can
//! update the stages the chunk still needs.

use super::chunk_state::{Chunk, StagedChunkEnum};
use super::dag::{EdgeKey, NodeKey};
use crate::coordination::GeneratorSnapshot;
use slotmap::Key;
use std::sync::Arc;

/// Tracks the progress and outstanding work for a single chunk position.
///
/// The scheduler advances the chunk to the later of `target_stage` and
/// `dependency_stage`. Compare these with `current_stage` to determine
/// which stages are still needed. An empty `chunk` can mean that a worker
/// holds the data while it advances a stage.
pub struct ChunkHolder {
    /// The stage requested by the current loading tickets.
    pub target_stage: StagedChunkEnum,
    /// The stage required by generation tasks that depend on this chunk.
    /// A neighbor may still need the chunk after the last ticket is removed.
    pub dependency_stage: StagedChunkEnum,
    pub current_stage: StagedChunkEnum,
    pub chunk: Option<Chunk>,
    /// The generator used when loading or creating the proto chunk.
    /// Only a failed noise stage can switch to a replacement generator mid-chunk.
    pub generator: Option<Arc<GeneratorSnapshot>>,
    pub occupied: NodeKey,
    pub occupied_by: EdgeKey,
    pub public: bool,
    pub refused: bool,
    pub tasks: [NodeKey; StagedChunkEnum::COUNT],
}

impl Default for ChunkHolder {
    fn default() -> Self {
        Self {
            target_stage: StagedChunkEnum::None,
            dependency_stage: StagedChunkEnum::None,
            current_stage: StagedChunkEnum::None,
            chunk: None,
            generator: None,
            occupied: NodeKey::null(),
            occupied_by: EdgeKey::null(),
            public: false,
            refused: false,
            tasks: [NodeKey::null(); StagedChunkEnum::COUNT],
        }
    }
}
