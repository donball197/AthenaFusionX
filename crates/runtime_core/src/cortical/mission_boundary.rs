//! Mission-boundary helpers – prevent residual goal contamination.

use std::collections::VecDeque;

/// Call exactly once when a node's required write(s) + verification command have succeeded.
/// Clears any remaining strategies so residual Mission-05 / audit language cannot continue.
pub fn force_mission_boundary_halt(strategy_queue: &mut VecDeque<String>, node_id: &str) {
    strategy_queue.clear();
    eprintln!(
        "[MISSION_BOUNDARY] Node {} contract satisfied – strategies cleared, forcing halt",
        node_id
    );
}
