//! The scene draw's answer and handoff types: the verdict folded over a hierarchy's hides and
//! culls ([`SceneShown`], [`SceneVerdict`]), the batches handed between the model walk and the
//! views' fill ([`ShownParts`]), and the terrain cell index ([`TerrainCell`], [`TerrainCells`]).
//! The fills themselves live in `benilla-scene`.

mod parts;
mod terrain;
mod verdict;

pub use crate::schedule::{LayerFill, ViewFill};
pub use parts::{part_lands, Judged, LeftPart, ShownParts, WalkCounts, WalkQueue, Walked};
pub use terrain::{TerrainCell, TerrainCells, CELL_CHUNKS};
pub use verdict::{body_of, BodyVerdicts, SceneShown, SceneVerdict};
