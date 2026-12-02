//! Reusable player flood fill for a single search.

use super::{state::State, strategy::Deadline};
use crate::{Direction, IVector2, Map, SearchError, Tiles};

pub(super) struct Reachability {
    width: usize,
    seen: Vec<u32>,
    generation: u32,
    queue: Vec<IVector2>,
    // Only move-optimal search needs walking distances.
    distances: Vec<i32>,
}

impl Reachability {
    pub(super) fn new(map: &Map, track_distances: bool) -> Self {
        let size = map.dimensions();
        let cells = size.x as usize * size.y as usize;
        Self {
            width: size.x as usize,
            seen: vec![0; cells],
            generation: 0,
            queue: Vec::new(),
            distances: if track_distances {
                vec![0; cells]
            } else {
                Vec::new()
            },
        }
    }

    fn index(&self, pos: IVector2) -> usize {
        pos.y as usize * self.width + pos.x as usize
    }

    /// Returns the walking cost to a reachable square. Walking is free in push space.
    pub(super) fn walking_cost(&self, map: &Map, pos: IVector2) -> Option<i32> {
        if !map.in_bounds(pos) {
            return None;
        }
        let index = self.index(pos);
        (self.seen[index] == self.generation)
            .then(|| self.distances.get(index).copied().unwrap_or(0))
    }

    /// Marks the reachable region and returns its smallest (y, x) coordinate.
    pub(super) fn fill(
        &mut self,
        map: &Map,
        state: &State,
        deadline: Deadline,
    ) -> Result<IVector2, SearchError> {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.seen.fill(0);
            self.generation = 1;
        }
        let start = state.player_position;
        let start_index = self.index(start);
        self.queue.clear();
        self.queue.push(start);
        self.seen[start_index] = self.generation;
        if !self.distances.is_empty() {
            self.distances[start_index] = 0;
        }

        let mut minimum = start;
        let mut head = 0;
        while head < self.queue.len() {
            if head % 64 == 0 {
                deadline.check()?;
            }
            let pos = self.queue[head];
            head += 1;
            if (pos.y, pos.x) < (minimum.y, minimum.x) {
                minimum = pos;
            }
            let distance = self.distances.get(self.index(pos)).copied();
            for direction in Direction::iter() {
                let next = pos + IVector2::from(direction);
                if !map.in_bounds(next) {
                    continue;
                }
                let index = self.index(next);
                if self.seen[index] == self.generation
                    || map[next].intersects(Tiles::Wall)
                    || state.box_positions.contains(&next)
                {
                    continue;
                }
                self.seen[index] = self.generation;
                if let Some(distance) = distance {
                    self.distances[index] = distance + 1;
                }
                self.queue.push(next);
            }
        }
        Ok(minimum)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn moving_box_and_generation_rollover_invalidate_the_previous_region() {
        let map = Map::from_str("########\n#@  $ .#\n########").unwrap();
        let mut state = State::from(&map);
        let left = IVector2::new(1, 1);
        let right = IVector2::new(6, 1);
        let old_box = IVector2::new(4, 1);
        let new_box = IVector2::new(3, 1);
        let mut reach = Reachability::new(&map, true);

        assert_eq!(reach.fill(&map, &state, Deadline::default()).unwrap(), left);
        assert_eq!(reach.walking_cost(&map, new_box), Some(2));
        assert_eq!(reach.walking_cost(&map, right), None);

        state.box_positions.remove(old_box);
        state.box_positions.insert(new_box);
        state.player_position = right;
        reach.generation = u32::MAX;
        assert_eq!(
            reach.fill(&map, &state, Deadline::default()).unwrap(),
            old_box
        );
        assert_eq!(reach.walking_cost(&map, left), None);
        assert_eq!(reach.walking_cost(&map, old_box), Some(2));
        assert_eq!(reach.walking_cost(&map, right), Some(0));

        let mut free_walk = Reachability::new(&map, false);
        assert_eq!(
            free_walk.fill(&map, &state, Deadline::default()).unwrap(),
            old_box
        );
        assert_eq!(free_walk.walking_cost(&map, old_box), Some(0));
        assert_eq!(free_walk.walking_cost(&map, new_box), None);
    }
}
