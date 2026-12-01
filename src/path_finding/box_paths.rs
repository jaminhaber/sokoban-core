//! Box-movement helpers used by replay/UI code, not by the solver search.
//!
//! Given a starting box position, [`box_move_waypoints`] computes every
//! `(target_position, push_direction)` reachable via a sequence of legal
//! pushes. [`construct_box_path`] turns that table into a concrete sequence
//! of box positions and [`construct_player_path`] walks the player along
//! that sequence using [`super::astar::find_path`].

use std::{
    collections::{hash_map, HashMap, VecDeque},
    ops::Deref,
};

use rustc_hash::FxHashSet;

use crate::{direction::Direction, map::Map, math::IVector2};

use super::astar::find_path;
use super::reachability::reachable_area;

type Push = (IVector2, Direction);

/// Minimum push counts and the predecessor of each reachable push.
/// Borrow the cost table as a `HashMap` for lookup and iteration, or use
/// `into()` to take ownership of the costs when path reconstruction is complete.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BoxWaypoints {
    origin: IVector2,
    costs: HashMap<Push, u64>,
    // The preceding box square is implicit in the current push direction.
    parents: HashMap<Push, Direction>,
}

impl Deref for BoxWaypoints {
    type Target = HashMap<Push, u64>;

    fn deref(&self) -> &Self::Target {
        &self.costs
    }
}

impl From<BoxWaypoints> for HashMap<Push, u64> {
    fn from(waypoints: BoxWaypoints) -> Self {
        waypoints.costs
    }
}

impl<'a> IntoIterator for &'a BoxWaypoints {
    type Item = (&'a Push, &'a u64);
    type IntoIter = hash_map::Iter<'a, Push, u64>;

    fn into_iter(self) -> Self::IntoIter {
        self.costs.iter()
    }
}

impl IntoIterator for BoxWaypoints {
    type Item = (Push, u64);
    type IntoIter = hash_map::IntoIter<Push, u64>;

    fn into_iter(self) -> Self::IntoIter {
        self.costs.into_iter()
    }
}

/// Calculates the waypoints for a box to move from its current position to
/// every position it can reach via legal pushes.
// TODO:
// 1. Make this generic over the cost metric so callers can prefer move-count
//    over push-count when finding "best" box paths.
// 2. Computing the full player-reachable area on every iteration is expensive.
//    Possible optimizations:
//    - Precompute graph cut vertices to quickly decide whether the player
//      can reach a particular side of a box. This skips the per-step BFS
//      but doesn't yield concrete paths, so it can't be used for move-optimal
//      pathfinding. Reference: <http://sokoban.ws/blog/?p=843>
//    - Use `find_path` and seed each new search with the previous search's
//      endpoint — the Manhattan heuristic stays small and most calls are
//      faster.
//    - Maintain the player-reachable area incrementally across iterations.
pub fn box_move_waypoints(map: &Map, initial_box_position: IVector2) -> BoxWaypoints {
    debug_assert!(
        map.box_positions().contains(&initial_box_position),
        "box position does not exist"
    );

    let mut waypoints = BoxWaypoints {
        origin: initial_box_position,
        costs: HashMap::new(),
        parents: HashMap::new(),
    };
    let mut deque = VecDeque::from([(initial_box_position, map.player_position(), None, 0)]);

    while let Some((box_position, player_position, previous_push, cost)) = deque.pop_front() {
        let player_reachable_area = reachable_area(player_position, |position| {
            (position == initial_box_position || map.can_move(position)) && position != box_position
        });

        let new_cost = cost + 1;
        for push_direction in Direction::iter() {
            let new_box_position = box_position + &push_direction.into();
            if !(new_box_position == initial_box_position || map.can_move(new_box_position)) {
                continue;
            }
            let new_player_position = box_position - &push_direction.into();
            if !player_reachable_area.contains(&new_player_position) {
                continue;
            }

            let push = (new_box_position, push_direction);
            if let hash_map::Entry::Vacant(entry) = waypoints.costs.entry(push) {
                entry.insert(new_cost);
                if let Some(parent) = previous_push {
                    waypoints.parents.insert(push, parent);
                }
                deque.push_back((
                    new_box_position,
                    box_position,
                    Some(push_direction),
                    new_cost,
                ));
            }
        }
    }

    waypoints
}

/// Creates a path for a box to move from its current position to a target
/// position, using a waypoints table from [`box_move_waypoints`].
pub fn construct_box_path(from: IVector2, to: IVector2, waypoints: &BoxWaypoints) -> Vec<IVector2> {
    assert_eq!(
        from, waypoints.origin,
        "waypoints belong to a different box"
    );
    if from == to {
        return vec![from];
    }
    let mut direction = Direction::iter()
        .filter_map(|dir| waypoints.get(&(to, dir)).map(|&cost| (dir, cost)))
        .min_by_key(|&(_, cost)| cost)
        .unwrap_or_else(|| panic!("no box waypoint reaches {to} from {from}"))
        .0;

    let mut current = to;
    let mut path = vec![current];
    loop {
        let parent = waypoints.parents.get(&(current, direction));
        current -= IVector2::from(direction);
        path.push(current);
        let Some(&prev_dir) = parent else { break };
        direction = prev_dir;
    }
    path.reverse();
    path
}

/// Constructs a player path that follows a given box path — the moves the
/// player has to make in order to push the box from cell to cell.
pub fn construct_player_path(
    map: &Map,
    mut player_position: IVector2,
    box_path: &[IVector2],
) -> Vec<IVector2> {
    let mut path = Vec::new();
    let initial_box_position = *box_path.first().unwrap();
    for box_positions in box_path.windows(2) {
        let direction = box_positions[1] - box_positions[0];
        let new_player_position = box_positions[0] - direction;
        path.append(
            &mut find_path(player_position, new_player_position, |position| {
                (position == initial_box_position || map.can_move(position))
                    && position != box_positions[0]
            })
            .unwrap(),
        );
        player_position = box_positions[0];
    }
    path.push(player_position);
    path
}

/// Returns the set of box positions the player can reach and push from at
/// least one direction.
pub fn pushable_boxes(map: &Map) -> FxHashSet<IVector2> {
    let player_reachable_area =
        reachable_area(map.player_position(), |position| map.can_move(position));
    let mut pushable_boxes: FxHashSet<IVector2> = FxHashSet::default();
    for box_position in map.box_positions() {
        for direction in Direction::iter() {
            let player_position = box_position - &direction.into();
            let new_box_position = box_position + &direction.into();
            if player_reachable_area.contains(&player_position) && map.can_move(new_box_position) {
                pushable_boxes.insert(box_position);
                break;
            }
        }
    }
    pushable_boxes
}
