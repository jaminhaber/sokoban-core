//! Minimum-cost bipartite matching between boxes and goals.

use smallvec::{smallvec, SmallVec};

/// Returns the minimum cost and the column assigned to each row of a square,
/// row-major cost matrix. An edge with cost `i32::MAX` is forbidden.
///
/// Returns `None` for an invalid matrix size, an infeasible assignment, or a
/// total outside the range of `i32`. The Hungarian algorithm uses O(n³) time
/// and O(n) auxiliary space.
pub fn min_cost_matching(cost: &[i32], n: usize) -> Option<(i32, Vec<usize>)> {
    let mut assignment = Vec::new();
    let Ok(total) = hungarian(cost, n, Some(&mut assignment), || {
        Ok::<_, std::convert::Infallible>(())
    });
    Some((total?, assignment))
}

/// The solver needs only the lower bound, so it can skip exporting the assignment.
pub(crate) fn min_matching_cost<E>(
    cost: &[i32],
    n: usize,
    check: impl FnMut() -> Result<(), E>,
) -> Result<Option<i32>, E> {
    hungarian(cost, n, None, check)
}

#[derive(Clone, Default)]
struct Column {
    row: usize,
    potential: i64,
    predecessor: usize,
    slack: i64,
    in_tree: bool,
}

fn hungarian<E>(
    cost: &[i32],
    n: usize,
    assignment: Option<&mut Vec<usize>>,
    mut check: impl FnMut() -> Result<(), E>,
) -> Result<Option<i32>, E> {
    if n.checked_mul(n) != Some(cost.len()) {
        return Ok(None);
    }

    // One-based indices leave column zero as the root of each augmenting tree.
    // A zero row denotes a free column. Small puzzles fit inline.
    let mut columns: SmallVec<[Column; 16]> = smallvec![Column::default(); n + 1];
    let mut row_potential: SmallVec<[i64; 16]> = smallvec![0; n + 1];
    for row in 1..=n {
        columns[0].row = row;
        for col in &mut columns {
            col.slack = i64::MAX;
            col.in_tree = false;
        }

        let mut current = 0;
        loop {
            check()?;
            columns[current].in_tree = true;
            let tree_row = columns[current].row;
            let costs = &cost[(tree_row - 1) * n..tree_row * n];
            let mut delta = i64::MAX;
            let mut next = 0;

            for (j, col) in columns.iter_mut().enumerate().skip(1) {
                if col.in_tree {
                    continue;
                }
                let edge = costs[j - 1];
                if edge != i32::MAX {
                    let reduced = i64::from(edge) - row_potential[tree_row] - col.potential;
                    if reduced < col.slack {
                        col.slack = reduced;
                        col.predecessor = current;
                    }
                }
                // Slack includes edges from *all* rows already in the tree.
                if col.slack < delta {
                    delta = col.slack;
                    next = j;
                }
            }
            if delta == i64::MAX {
                return Ok(None);
            }

            for col in &mut columns {
                if col.in_tree {
                    row_potential[col.row] += delta;
                    col.potential -= delta;
                } else if col.slack != i64::MAX {
                    col.slack -= delta;
                }
            }
            current = next;
            if columns[current].row == 0 {
                break;
            }
        }

        // Flip the augmenting path from the free column back to the root.
        while current != 0 {
            let prev = columns[current].predecessor;
            columns[current].row = columns[prev].row;
            current = prev;
        }
    }

    let Ok(total) = i32::try_from(-columns[0].potential) else {
        return Ok(None);
    };
    if let Some(assignment) = assignment {
        assignment.resize(n, 0);
        for (column, matched) in columns[1..].iter().enumerate() {
            assignment[matched.row - 1] = column;
        }
    }
    Ok(Some(total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_propagates_cancellation_during_an_augmentation() {
        let mut checks = 0;
        let cost = [0; 9];
        let cancelled = min_matching_cost(&cost, 3, || {
            checks += 1;
            if checks == 4 {
                Err("cancelled")
            } else {
                Ok(())
            }
        });
        assert_eq!(cancelled, Err("cancelled"));
        assert_eq!(min_cost_matching(&cost, 3).unwrap().0, 0);
    }
}
