use super::chunk_state::{Chunk, StagedChunkEnum};
use super::dag::{EdgeKey, NodeKey};
use slotmap::Key;

pub struct ChunkHolder {
    pub target_stage: StagedChunkEnum,
    /// Minimum stage required by generation dependencies (e.g. `StructureReferences` neighbors).
    /// May exceed `target_stage` when this chunk is needed by a neighbor's generation task
    /// but isn't in the player's view radius. Tasks up to this stage are scheduled but the
    /// chunk is not made public and is unloaded once the dependency is satisfied.
    pub dependency_stage: StagedChunkEnum,
    pub current_stage: StagedChunkEnum,
    pub chunk: Option<Chunk>,
    pub occupied: NodeKey,
    pub occupied_by: EdgeKey,
    pub public: bool,
    pub refused: bool,
    /// Refused-dependency error kept while this holder's own disk read was pending and its
    /// generation tasks were cancelled. The read's completion fails listeners with it if
    /// the loaded chunk cannot satisfy the fetch; a Full read just clears it.
    pub deferred_dependency_error: Option<String>,
    pub tasks: [NodeKey; StagedChunkEnum::COUNT],
}

impl Default for ChunkHolder {
    fn default() -> Self {
        Self {
            target_stage: StagedChunkEnum::None,
            dependency_stage: StagedChunkEnum::None,
            current_stage: StagedChunkEnum::None,
            chunk: None,
            occupied: NodeKey::null(),
            occupied_by: EdgeKey::null(),
            public: false,
            refused: false,
            deferred_dependency_error: None,
            tasks: [NodeKey::null(); StagedChunkEnum::COUNT],
        }
    }
}
