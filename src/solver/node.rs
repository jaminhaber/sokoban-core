//! Search node representation and successor generation.

use smallvec::SmallVec;
use std::{cmp::Ordering, rc::Rc};

use super::{
    reachability::Reachability,
    state::{State, StateKey},
    strategy::Deadline,
    Solver, Strategy,
};
use crate::{
    deadlock::{introduces_2x2_deadlock, introduces_corral_deadlock, introduces_freeze_deadlock},
    direction::Direction,
    SearchError, Tiles,
};

/// A generated push with the cost and lower bound used by both searches.
pub(super) struct Node {
    pub state: State,
    pub cost: i32,
    pub heuristic: i32,
    pub priority: i32,
}

/// The A* heap shares the table's canonical key. A queued cost lets stale
/// entries be discarded after a cheaper route to the same state is found.
pub(super) struct FrontierEntry {
    pub key: Rc<StateKey>,
    pub cost: i32,
    pub priority: i32,
}

impl Node {
    fn new(
        state: State,
        cost: i32,
        solver: &Solver,
        deadline: Deadline,
    ) -> Result<Option<Self>, SearchError> {
        let heuristic = state.heuristic(solver, deadline)?;
        if heuristic == i32::MAX {
            return Ok(None);
        }
        let priority = match solver.strategy() {
            Strategy::Fast => {
                cost.saturating_add((heuristic as f32 * solver.fast_weight()).ceil() as i32)
            }
            Strategy::Greedy => heuristic,
            Strategy::OptimalPush | Strategy::OptimalMove => cost.saturating_add(heuristic),
        };
        Ok(Some(Self {
            state,
            cost,
            heuristic,
            priority,
        }))
    }

    pub(super) fn start(
        solver: &Solver,
        reach: &mut Reachability,
        deadline: Deadline,
    ) -> Result<Self, SearchError> {
        let mut node =
            Self::new(solver.map().into(), 0, solver, deadline)?.ok_or(SearchError::NoSolution)?;
        if solver.strategy() != Strategy::OptimalMove && !node.state.box_positions.is_empty() {
            node.state.player_position = reach.fill(solver.map(), &node.state, deadline)?;
        }
        Ok(node)
    }

    /// Generates successor nodes by enumerating all legal pushes.
    ///
    /// This function performs a single BFS to compute player reachability and
    /// shortest move distances from the current player position. It then tests
    /// each box and direction for:
    ///
    /// 1. Player can reach the behind-square.
    /// 2. Destination square is free.
    /// 3. Destination is not a dead square in the push-distance abstraction.
    /// 4. Resulting configuration does not introduce a freeze deadlock.
    ///
    /// Tunnel macros are applied as forced sequences of pushes through
    /// corridors.
    pub(super) fn successors(
        state: &State,
        cost: i32,
        solver: &Solver,
        reach: &mut Reachability,
        deadline: Deadline,
    ) -> Result<SmallVec<[Self; 8]>, SearchError> {
        let mut successors = SmallVec::<[Self; 8]>::new();
        reach.fill(solver.map(), state, deadline)?;
        let bounds = &solver.push_distances(deadline)?.0;
        let tunnels = if solver.tunnel_macros() {
            Some(solver.tunnels_with_deadline(deadline)?)
        } else {
            None
        };

        for box_position in &state.box_positions {
            for push_direction in Direction::iter() {
                deadline.check()?;
                let behind = box_position - &push_direction.into();
                let Some(walk) = reach.walking_cost(solver.map(), behind) else {
                    continue;
                };

                let mut new_box_position = box_position + &push_direction.into();

                // Destination must be a free floor tile.
                if !solver.map().in_bounds(new_box_position)
                    || solver.map()[new_box_position].intersects(Tiles::Wall)
                    || state.box_positions.contains(&new_box_position)
                {
                    continue;
                }

                // Dead-square pruning based on push-distance abstraction.
                if !bounds.contains_key(&new_box_position) {
                    continue;
                }

                let mut new_player_position = box_position;
                let mut pushes = 1;

                // Tunnel macro: optionally compress forced corridor segments.
                while tunnels.is_some_and(|t| t.contains(&(new_box_position, push_direction))) {
                    let next = new_box_position + &push_direction.into();
                    if !solver.map().in_bounds(next)
                        || solver.map()[next].intersects(Tiles::Wall)
                        || state.box_positions.contains(&next)
                    {
                        break;
                    }
                    new_player_position = new_box_position;
                    new_box_position = next;
                    pushes += 1;
                }

                let mut new_box_positions = state.box_positions.clone();
                new_box_positions.remove(box_position);
                new_box_positions.insert(new_box_position);

                // Reject closed 2×2 blocks before checking the full frozen component.
                if introduces_2x2_deadlock(solver.map(), new_box_position, &new_box_positions) {
                    continue;
                }

                // Skip pushes that freeze any off-goal box. Note: the pushed
                // box being on a goal is *not* enough — we must check the whole
                // frozen connected component (see `introduces_freeze_deadlock`).
                if introduces_freeze_deadlock(solver.map(), new_box_position, &new_box_positions) {
                    continue;
                }

                // Conservative PI-corral check, opt-in via `with_corral_pruning`.
                // Costs two extra BFSes per push, so it's off by default and
                // only worth turning on for levels where freeze + 2×2 alone
                // can't keep the search bounded.
                if solver.corral_pruning()
                    && introduces_corral_deadlock(
                        solver.map(),
                        new_box_position,
                        &new_box_positions,
                        new_player_position,
                    )
                {
                    continue;
                }

                let child = State {
                    player_position: new_player_position,
                    box_positions: new_box_positions,
                };
                let child_cost = match solver.strategy() {
                    Strategy::Greedy => 0,
                    _ => cost + walk + pushes,
                };
                if let Some(node) = Self::new(child, child_cost, solver, deadline)? {
                    successors.push(node);
                }
            }
        }

        // Finish reading the parent's walking costs before reusing its buffer
        // for each child's canonical region. Move-optimal keys keep the exact player.
        if solver.strategy() != Strategy::OptimalMove {
            for child in &mut successors {
                child.state.player_position = reach.fill(solver.map(), &child.state, deadline)?;
            }
        }

        // Sort low-priority-first. For IDA* this lets the depth-first search
        // try the most promising branch first and short-circuit on `Found`;
        // for A* it improves cache locality of recently-pushed heap entries.
        successors.sort_by_key(|n| n.priority);
        deadline.check()?;
        Ok(successors)
    }
}

impl Eq for FrontierEntry {}

impl PartialEq for FrontierEntry {
    // BinaryHeap only consults `Ord`, so this just needs to be consistent with
    // it. Comparing on priority alone is enough — and avoids an expensive
    // full-state equality check on every push/pop.
    fn eq(&self, other: &Self) -> bool {
        self.priority == other.priority
    }
}

impl Ord for FrontierEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        self.priority.cmp(&other.priority).reverse()
    }
}

impl PartialOrd for FrontierEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
