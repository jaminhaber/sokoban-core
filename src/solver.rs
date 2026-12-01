//! A solver for the Sokoban problem.
//!
//! # Quick start
//!
//! ```no_run
//! use sokoban_core::prelude::*;
//! use std::str::FromStr;
//!
//! let map = Map::from_str("#####\n#@$.#\n#####\n").unwrap();
//! let solver = Solver::new(map, Strategy::Fast);
//! let actions = solver.a_star_search().unwrap();
//! assert!(!actions.is_empty());
//! ```
//!
//! # Two orthogonal axes
//!
//! The solver has two independent dials:
//!
//! - **Algorithm** — [`Solver::a_star_search`] vs [`Solver::ida_star_search`].
//!   Trades memory for time.
//! - **Strategy** — [`Strategy::Fast`], [`Strategy::Greedy`],
//!   [`Strategy::OptimalPush`], [`Strategy::OptimalMove`]. Controls the cost
//!   function and which solution dimension is being optimized.
//!
//! ## Choosing an algorithm
//!
//! | | A* | IDA* |
//! |---|---|---|
//! | Memory | grows with reachable state space (potentially GB) | current DFS path and siblings, plus the heuristic cache |
//! | Time | reopens a state when its best cost improves | re-expands states across iterations |
//! | Returns | the [`Actions`] sequence | only `Ok(())` |
//! | Use when | enough RAM, want the actual moves | A* is OOMing, or you only need solvability |
//!
//! ## Choosing a strategy
//!
//! | Strategy | `g` | priority `f` | Optimality |
//! |---|---|---|---|
//! | [`Strategy::Fast`] *(default)* | pushes | `g + w·h`, `w = 2` | within `w×` factor of optimum |
//! | [`Strategy::Greedy`] | 0 | `h` only | not optimal — can be much longer |
//! | [`Strategy::OptimalPush`] | pushes | `g + h` | minimum push count |
//! | [`Strategy::OptimalMove`] | moves | `g + h` | minimum player-step count |
//!
//! All four use the same heuristic `h`: minimum-cost bipartite matching of
//! boxes to goals over the empty-board push-distance abstraction. It is
//! admissible (never overestimates), which is what gives the optimal modes
//! their guarantee and `Fast`'s bounded-suboptimal guarantee.
//!
//! `Greedy` ignores `g` entirely. It still works inside the [`a_star_search`]
//! framework because setting every node's `g` to zero turns the reopen check
//! into visited-once semantics. IDA* with `Greedy` is well-defined but
//! converges poorly — prefer [`a_star_search`] for greedy.
//!
//! ## Configuration
//!
//! Builder methods on [`Solver`] tune the search:
//!
//! - [`Solver::with_fast_weight`] — override `Fast`'s weight; `w = 1.0`
//!   collapses `Fast` to `OptimalPush`.
//! - [`Solver::with_tunnel_macros`] — compress forced corridor pushes into a
//!   single successor. Cuts depth on tunnel-heavy maps.
//! - [`Solver::with_corral_pruning`] — extra conservative PI-corral deadlock
//!   check on every push. Off by default; expensive on easy levels but useful
//!   on hard ones.
//! - [`Solver::with_terminator`] — bound the search by wall-clock or iteration
//!   count.
//!
//! # Module layout
//!
//! - This file: the [`Solver`] struct, builder methods, and the A* / IDA*
//!   search loops that read directly from the solver's private state.
//! - `strategy`: the [`Strategy`] and [`Terminator`] enums plus the internal
//!   `TerminatorInner` and `IdaDfsResult` types.
//! - `preprocess`: pure functions that compute the push-distance abstraction
//!   (lower bounds + distance matrix) and the tunnel-macro table.
//! - `reconstruct`: walks the parent chain of canonical states and emits a
//!   valid player action sequence, simulating forward from the real initial
//!   state to find walking paths between pushes.
//! - `state` / `node`: the canonical `State` / `StateKey` types and the search
//!   `Node` with its successor generator. Private to the solver module — no
//!   other code in the crate touches them.
//!
//! [`a_star_search`]: Solver::a_star_search

mod node;
mod preprocess;
mod reachability;
mod reconstruct;
mod state;
mod strategy;

pub use strategy::{Strategy, Terminator};

use node::{FrontierEntry, Node};
use reachability::Reachability;
use state::StateKey;
use strategy::{Deadline, IdaDfsResult, TerminatorInner};

use crate::{box_set::BoxSet, direction::Direction, math::IVector2, Actions, Map, SearchError};
use rustc_hash::{FxHashMap, FxHashSet};
use std::{
    cell::{OnceCell, RefCell},
    collections::BinaryHeap,
    rc::Rc,
};

/// Maximum number of heuristic-cache entries before a wholesale flush. At
/// ~520 bytes per entry (BoxSet + i32 + map overhead), 1M caps memory near
/// 520 MB. Tune up if you have memory headroom and search hard levels.
const HEURISTIC_CACHE_LIMIT: usize = 1_000_000;

type LowerBounds = FxHashMap<IVector2, i32>;
type DistanceMatrix = FxHashMap<IVector2, FxHashMap<IVector2, i32>>;
type PushDistances = (LowerBounds, DistanceMatrix);

struct SearchRecord {
    cost: i32,
    parent: Option<Rc<StateKey>>,
}

type SearchRecords = FxHashMap<Rc<StateKey>, SearchRecord>;

/// A solver for the Sokoban problem.
///
/// Construct with [`Solver::new`], optionally chain builder methods, then
/// call [`Solver::a_star_search`] (returns the action sequence) or
/// [`Solver::ida_star_search`] (just confirms solvability with much less
/// memory).
///
/// The solver operates primarily in **push space** — each search edge is a
/// box push, and the player's walking moves between pushes are reconstructed
/// at the end. For [`Strategy::OptimalMove`], push edges are weighted by the
/// player's walking distance to the behind-square plus 1 for the push.
///
/// Expensive preprocessing (push distances, dead squares, tunnel macros) is
/// computed lazily on first access and cached on the solver. Cloning a
/// `Solver` is cheap before any preprocessing runs and copies the caches
/// after. Construct a fresh `Solver` per level if you don't need to share.
///
/// See the [module-level docs](crate::solver) for a comparison of strategies
/// and search algorithms.
#[derive(Clone, Debug)]
pub struct Solver {
    map: Map,
    strategy: Strategy,

    // Weighted A* parameter for Strategy::Fast.
    fast_weight: f32,

    // Whether to compress forced corridor pushes using tunnel macros.
    tunnel_macros: bool,

    // Whether to run the conservative PI-corral deadlock check on each push.
    // Off by default: the per-push cost (two BFSes) outweighs the pruning win
    // on small/easy levels. Enable on hard levels where freeze and 2×2 alone
    // are not enough to keep the search bounded.
    corral_pruning: bool,

    // Cached push-distance precompute. `compute_push_distances` returns both
    // halves from a single pass of reverse BFS over the goal cells; sharing one
    // `OnceCell` ensures that pass runs once even if both accessors are called.
    //
    // - `.0` is `lower_bounds`: minimum pushes from pos to any goal in the abstraction.
    // - `.1` is `distance_matrix`: minimum pushes from pos to that goal in the abstraction.
    push_distances: OnceCell<PushDistances>,

    // tunnel macros keyed by (box_position, push_direction)
    tunnels: OnceCell<FxHashSet<(IVector2, Direction)>>,

    // Heuristic memoization keyed on box configuration. The matching heuristic
    // depends only on box positions (player position is irrelevant), so the
    // same h-value applies to every state with the same `BoxSet`. A* and IDA*
    // visit each `BoxSet` many times, often with different player positions or
    // along different paths; this avoids paying the O(n³) matching cost on
    // every revisit. Wrapped in `RefCell` because `State::heuristic` is called
    // through `&Solver`.
    heuristic_cache: RefCell<FxHashMap<BoxSet, i32>>,

    terminator: Terminator,
}

// =====================================================================
// Construction & builder methods.
// =====================================================================

impl Solver {
    /// Creates a new `Solver`.
    ///
    /// Expensive preprocessing (push distances, dead squares, tunnels) is
    /// computed lazily the first time it is needed.
    pub fn new(map: Map, strategy: Strategy) -> Self {
        Self {
            map,
            strategy,
            fast_weight: 2.0,
            tunnel_macros: false,
            corral_pruning: false,
            push_distances: OnceCell::new(),
            tunnels: OnceCell::new(),
            heuristic_cache: RefCell::new(FxHashMap::default()),
            terminator: Terminator::None,
        }
    }

    /// Enables or disables tunnel macro compression.
    ///
    /// When enabled, successor generation will repeatedly push boxes through
    /// detected tunnel corridors as a single successor, reducing search depth.
    /// Keep this off if your tunnel detector is overly aggressive for some
    /// level set.
    pub fn with_tunnel_macros(mut self, enabled: bool) -> Self {
        self.tunnel_macros = enabled;
        self
    }

    /// Returns whether tunnel macro compression is enabled.
    pub fn tunnel_macros(&self) -> bool {
        self.tunnel_macros
    }

    /// Enables or disables the conservative PI-corral deadlock check.
    ///
    /// When enabled, after each push the solver checks whether the just-pushed
    /// box ended up in a connected region the player can no longer enter and
    /// can no longer change. Such *frozen corrals* are deadlocks if they
    /// aren't fully solved.
    ///
    /// Off by default. The check costs two extra BFSes per push, which on
    /// easy levels outweighs the pruning benefit. Enable it for hard levels
    /// where the search would otherwise blow up.
    pub fn with_corral_pruning(mut self, enabled: bool) -> Self {
        self.corral_pruning = enabled;
        self
    }

    /// Returns whether corral pruning is enabled.
    pub fn corral_pruning(&self) -> bool {
        self.corral_pruning
    }

    /// Sets the terminator for the solver.
    pub fn with_terminator(mut self, terminator: Terminator) -> Self {
        self.terminator = terminator;
        self
    }

    /// Sets the weight used by `Strategy::Fast` (weighted A*).
    ///
    /// `weight = 1.0` behaves like optimal A* in push space.
    /// Larger values tend to find solutions faster but may sacrifice
    /// optimality. Non-finite weights (NaN, ±INFINITY) and weights below
    /// 1.0 are clamped to 1.0; weights above [`Self::MAX_FAST_WEIGHT`] are
    /// clamped to that ceiling so the priority computation stays in i32 range.
    pub fn with_fast_weight(mut self, weight: f32) -> Self {
        self.fast_weight = if weight.is_nan() || weight < 1.0 {
            1.0
        } else {
            weight.min(Self::MAX_FAST_WEIGHT)
        };
        self
    }

    /// Upper clamp for [`Self::with_fast_weight`]. Keeps `pushes + w*h` in
    /// i32 range for any plausible heuristic value.
    pub const MAX_FAST_WEIGHT: f32 = 1e6;

    /// Returns the terminator.
    pub fn terminator(&self) -> Terminator {
        self.terminator
    }

    /// Returns the map.
    pub fn map(&self) -> &Map {
        &self.map
    }

    /// Returns the strategy.
    pub fn strategy(&self) -> Strategy {
        self.strategy
    }

    /// Returns the Fast-mode heuristic weight.
    pub fn fast_weight(&self) -> f32 {
        self.fast_weight
    }
}

// =====================================================================
// Heuristic cache (used by `State::heuristic` through `&Solver`).
// =====================================================================

impl Solver {
    /// Returns the cached heuristic for `boxes`, if any.
    pub(crate) fn cached_heuristic(&self, boxes: &BoxSet) -> Option<i32> {
        self.heuristic_cache.borrow().get(boxes).copied()
    }

    /// Records `h` as the heuristic for `boxes` in the per-solver cache.
    ///
    /// The cache is hard-capped at [`HEURISTIC_CACHE_LIMIT`] entries. Once
    /// full it is cleared rather than evicted entry-by-entry — losing some
    /// hits is acceptable, but unbounded growth on hard searches is not.
    pub(crate) fn cache_heuristic(&self, boxes: BoxSet, h: i32) {
        let mut cache = self.heuristic_cache.borrow_mut();
        if cache.len() >= HEURISTIC_CACHE_LIMIT {
            cache.clear();
        }
        cache.insert(boxes, h);
    }
}

// =====================================================================
// Lazy preprocessing accessors.
// =====================================================================

impl Solver {
    /// Returns lower bounds (dead-square / min-to-any-goal) computed from push
    /// distances.
    pub fn lower_bounds(&self) -> &FxHashMap<IVector2, i32> {
        &self
            .push_distances(Deadline::default())
            .expect("unlimited preprocessing")
            .0
    }

    /// Returns the push distance matrix used by the matching heuristic.
    pub fn distance_matrix(&self) -> &FxHashMap<IVector2, FxHashMap<IVector2, i32>> {
        &self
            .push_distances(Deadline::default())
            .expect("unlimited preprocessing")
            .1
    }

    /// Returns the cached `(lower_bounds, distance_matrix)` pair, computing it
    /// on first access. Both halves come from a single pass of
    /// [`preprocess::compute_push_distances`] so the BFS work runs once.
    fn push_distances(&self, deadline: Deadline) -> Result<&PushDistances, SearchError> {
        if let Some(distances) = self.push_distances.get() {
            return Ok(distances);
        }
        let distances = preprocess::compute_push_distances(&self.map, deadline)?;
        Ok(self.push_distances.get_or_init(|| distances))
    }

    /// Returns the tunnel macro table.
    pub fn tunnels(&self) -> &FxHashSet<(IVector2, Direction)> {
        self.tunnels_with_deadline(Deadline::default())
            .expect("unlimited preprocessing")
    }

    fn tunnels_with_deadline(
        &self,
        deadline: Deadline,
    ) -> Result<&FxHashSet<(IVector2, Direction)>, SearchError> {
        if let Some(tunnels) = self.tunnels.get() {
            return Ok(tunnels);
        }
        let bounds = &self.push_distances(deadline)?.0;
        let tunnels = preprocess::compute_tunnels(&self.map, bounds, deadline)?;
        Ok(self.tunnels.get_or_init(|| tunnels))
    }

    /// Returns whether `(box_pos, dir)` is a tunnel macro step.
    pub fn is_tunnel(&self, box_pos: IVector2, dir: Direction) -> bool {
        self.tunnels().contains(&(box_pos, dir))
    }
}

// =====================================================================
// Search loops.
// =====================================================================

impl Solver {
    /// Searches for a solution using A* / weighted A* depending on the
    /// strategy. Returns the player's [`Actions`] sequence on success.
    ///
    /// # How it works
    ///
    /// This is the standard A* main loop:
    ///
    /// 1. A `BinaryHeap` open-list keyed on `f = g + w·h`, where `g` is the
    ///    cost-to-come (pushes / moves / 0 depending on the [`Strategy`]) and
    ///    `h` is the bipartite-matching heuristic.
    /// 2. One record per canonical state stores its best cost and parent. Full
    ///    state equality distinguishes hash collisions.
    /// 3. **Reopening** — when a cheaper path to a known state is found, the
    ///    state is requeued. Reopening is required for correctness with
    ///    non-uniform edge costs (move-optimal search) and is still useful in
    ///    push-optimal search even though edges are unit-cost.
    /// 4. On goal pop, the parent chain is walked back to the start and
    ///    forward-simulated with [`crate::path_finding::find_path`] to emit a
    ///    valid `Move`/`Push` sequence.
    ///
    /// # Memory
    ///
    /// The search table owns one full key per discovered state. Heap entries
    /// and parent links share these keys. Hard levels can still use substantial memory.
    /// If memory matters more than time, use [`Solver::ida_star_search`].
    ///
    /// # Errors
    ///
    /// - [`SearchError::NoSolution`] — the level is unsolvable (or unsolvable
    ///   under the configured [`Strategy`]).
    /// - [`SearchError::Terminated`] — the configured [`Terminator`]'s
    ///   wall-clock or iteration budget was exhausted.
    pub fn a_star_search(&self) -> Result<Actions, SearchError> {
        let mut terminator = TerminatorInner::new(self.terminator)?;
        let mut reach = Reachability::new(&self.map, self.strategy == Strategy::OptimalMove);
        let start = Node::start(self, &mut reach, terminator.deadline)?;
        let start_key = Rc::new(StateKey::new(start.state));
        let mut records = SearchRecords::default();
        records.insert(
            Rc::clone(&start_key),
            SearchRecord {
                cost: 0,
                parent: None,
            },
        );
        let mut heap = BinaryHeap::from([FrontierEntry {
            key: start_key,
            cost: 0,
            priority: start.priority,
        }]);

        while let Some(entry) = heap.pop() {
            terminator.tick()?;
            if records[&entry.key].cost != entry.cost {
                continue;
            }

            let state = entry.key.state();
            if state.is_solved(self) {
                return reconstruct::actions_from_chain(
                    &self.map,
                    &entry.key,
                    &records,
                    terminator.deadline,
                );
            }

            for child in Node::successors(state, entry.cost, self, &mut reach, terminator.deadline)?
            {
                let candidate = StateKey::new(child.state);
                let key = match records.get_key_value(&candidate) {
                    Some((_, record)) if record.cost <= child.cost => continue,
                    Some((stored, _)) => Rc::clone(stored),
                    None => Rc::new(candidate),
                };
                records.insert(
                    Rc::clone(&key),
                    SearchRecord {
                        cost: child.cost,
                        parent: Some(Rc::clone(&entry.key)),
                    },
                );
                heap.push(FrontierEntry {
                    key,
                    cost: child.cost,
                    priority: child.priority,
                });
            }
        }

        terminator.deadline.check()?;
        Err(SearchError::NoSolution)
    }

    /// Solves the Sokoban level using **IDA\*** (Iterative Deepening A*).
    /// Returns only `Ok(())` on success — no action sequence.
    ///
    /// # How it works
    ///
    /// IDA* performs repeated depth-first searches with monotonically
    /// increasing `f = g + h` thresholds:
    ///
    /// 1. Start with `threshold = h(start)`.
    /// 2. DFS from the start state, pruning any node whose `f` exceeds the
    ///    threshold and remembering the smallest `f` that was pruned.
    /// 3. If the DFS hits a goal, return `Found`. Otherwise raise the threshold
    ///    to the smallest pruned `f` and DFS again.
    ///
    /// Cycle checking is **path-based**: a state is added to a `visited` set
    /// on entry and removed on return, so only ancestors on the current DFS
    /// path are considered "seen." There is no global transposition table —
    /// that's the trade that buys IDA*'s low memory cost.
    ///
    /// # Memory vs time
    ///
    /// IDA* retains the current path, pending siblings, a reusable board flood
    /// buffer and the per-solver heuristic cache. It re-expands states across
    /// threshold iterations.
    ///
    /// # Cost model
    ///
    /// - `OptimalPush` / `Fast`: `g = pushes`.
    /// - `OptimalMove`: `g = moves`. Much slower because the search space is
    ///   bigger (player position matters).
    /// - `Greedy`: `g = 0`, so `f = h`. Well-defined but converges poorly under
    ///   iterative deepening — prefer [`Solver::a_star_search`] for greedy.
    ///
    /// # Errors
    ///
    /// - [`SearchError::NoSolution`] — exhausted all reachable thresholds.
    /// - [`SearchError::Terminated`] — the [`Terminator`] budget triggered.
    pub fn ida_star_search(&self) -> Result<(), SearchError> {
        let mut terminator = TerminatorInner::new(self.terminator)?;
        let mut reach = Reachability::new(&self.map, self.strategy == Strategy::OptimalMove);
        let start = Node::start(self, &mut reach, terminator.deadline)?;
        let mut threshold = start.heuristic;
        let mut visited = FxHashSet::default();

        loop {
            match self.ida_dfs(&start, threshold, &mut visited, &mut terminator, &mut reach)? {
                IdaDfsResult::Found => return Ok(()),
                IdaDfsResult::NextThreshold(next) => {
                    if next == i32::MAX {
                        return Err(SearchError::NoSolution);
                    }
                    threshold = next;
                }
            }
        }
    }

    /// Performs one IDA* depth-first search iteration for a given `threshold`.
    ///
    /// Uses **path-based** cycle checking via `visited`: the current state's
    /// key is inserted on entry and removed on return, so only ancestors on
    /// the current DFS path are considered "seen."
    fn ida_dfs(
        &self,
        node: &Node,
        threshold: i32,
        visited: &mut FxHashSet<StateKey>,
        terminator: &mut TerminatorInner,
        reach: &mut Reachability,
    ) -> Result<IdaDfsResult, SearchError> {
        terminator.tick()?;

        // IDA* uses the unweighted lower bound even when Fast orders children
        // by weighted priority.
        let f = node.cost.saturating_add(node.heuristic);
        if f > threshold {
            return Ok(IdaDfsResult::NextThreshold(f));
        }
        if node.state.is_solved(self) {
            return Ok(IdaDfsResult::Found);
        }

        let key = StateKey::new(node.state.clone());
        if !visited.insert(key.clone()) {
            // Cycle on the current DFS path; ignore.
            return Ok(IdaDfsResult::NextThreshold(i32::MAX));
        }

        let mut min_next = i32::MAX;
        for succ in Node::successors(&node.state, node.cost, self, reach, terminator.deadline)? {
            match self.ida_dfs(&succ, threshold, visited, terminator, reach)? {
                IdaDfsResult::Found => {
                    visited.remove(&key);
                    return Ok(IdaDfsResult::Found);
                }
                IdaDfsResult::NextThreshold(t) => {
                    if t < min_next {
                        min_next = t;
                    }
                }
            }
        }

        visited.remove(&key);
        Ok(IdaDfsResult::NextThreshold(min_next))
    }
}
