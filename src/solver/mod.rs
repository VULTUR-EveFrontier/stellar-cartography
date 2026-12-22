pub mod consensus;
pub mod geometry;
pub mod solve;

pub use consensus::{build_consensus, ConsensusEdge, ConsensusStatus, DistanceObservation};
pub use geometry::{round_tenth, MAX_PROPAGATED_ERROR_LY};
pub use solve::{procrustes_rms, solve_from_consensus, PlacementStatus, SolveOptions, SolveResult};
