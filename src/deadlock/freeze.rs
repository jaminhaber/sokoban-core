//! Freeze deadlocks caused by walls and mutually blocking boxes.

use std::collections::HashSet;

use smallvec::SmallVec;

use crate::{box_set::BoxSet, direction::Direction, map::Map, math::IVector2, tiles::Tiles};

/// A push along an axis needs both the destination and the standing square.
/// Ignoring player access deliberately gives the box every chance to escape.
fn has_open_axis(map: &Map, position: IVector2, boxes: &BoxSet) -> bool {
    let free = |p| map.in_bounds(p) && !map[p].intersects(Tiles::Wall) && !boxes.contains(&p);
    [IVector2::unit_x(), IVector2::unit_y()]
        .into_iter()
        .any(|axis| free(position - axis) && free(position + axis))
}

/// Peel away any box that could move if the player could stand anywhere.
/// Only neighbors of a removed box can acquire a newly open axis. At the
/// fixed point no remaining box can make the first push out of the group.
fn frozen_boxes(map: &Map, boxes: &BoxSet) -> BoxSet {
    let mut remaining = boxes.clone();
    let mut removed = SmallVec::<[IVector2; 16]>::new();
    for position in boxes {
        if has_open_axis(map, position, &remaining) {
            remaining.remove(position);
            removed.push(position);
        }
    }
    while let Some(position) = removed.pop() {
        for dir in Direction::iter() {
            let neighbor = position + IVector2::from(dir);
            if map.in_bounds(neighbor)
                && remaining.contains(&neighbor)
                && has_open_axis(map, neighbor, &remaining)
            {
                remaining.remove(neighbor);
                removed.push(neighbor);
            }
        }
    }
    remaining
}

/// Returns only the frozen boxes connected to the pushed box. Movable
/// neighbors and frozen boxes elsewhere cannot establish a deadlock here.
fn frozen_component(map: &Map, position: IVector2, boxes: &BoxSet) -> SmallVec<[IVector2; 8]> {
    debug_assert!(boxes.contains(&position));
    let mut component = SmallVec::<[IVector2; 8]>::new();
    if has_open_axis(map, position, boxes) {
        return component;
    }
    let mut frozen = frozen_boxes(map, boxes);
    if frozen.remove(position) {
        component.push(position);
    }
    let mut head = 0;
    while head < component.len() {
        let current = component[head];
        head += 1;
        for dir in Direction::iter() {
            let neighbor = current + IVector2::from(dir);
            if map.in_bounds(neighbor) && frozen.remove(neighbor) {
                component.push(neighbor);
            }
        }
    }
    component
}

/// Returns whether the pushed box belongs to a frozen group containing an
/// off-goal box. A group entirely on goals is already in a solved position.
pub fn introduces_freeze_deadlock(
    map: &Map,
    box_position: IVector2,
    box_positions: &BoxSet,
) -> bool {
    frozen_component(map, box_position, box_positions)
        .iter()
        .any(|&p| !map[p].intersects(Tiles::Goal))
}

/// Checks whether the box is frozen by walls and other boxes. If so, adds
/// its connected component of frozen boxes to `visited`.
pub fn is_freeze_deadlock(
    map: &Map,
    box_position: IVector2,
    box_positions: &BoxSet,
    visited: &mut HashSet<IVector2>,
) -> bool {
    let component = frozen_component(map, box_position, box_positions);
    let frozen = !component.is_empty();
    visited.extend(component);
    frozen
}

/// Calculates all boxes frozen in the initial configuration.
pub fn calculate_useless_boxes(map: &Map) -> HashSet<IVector2> {
    frozen_boxes(map, map.box_positions()).iter().collect()
}
