//! Splits a system of equations into parts that can be solved one after another.
//!
//! The input is only which unknowns each equation touches. From that:
//!
//! 1. A maximum matching pairs equations with unknowns, one to one, as far
//!    as that can go.
//! 2. What the matching leaves over divides the system in three (the
//!    Dulmage-Mendelsohn decomposition). The *over-determined* part has more
//!    equations than unknowns: redundant dimensions, or a conflict. The
//!    *under-determined* part has unknowns to spare: geometry still free to
//!    move. The rest is *square*: as many equations as unknowns.
//! 3. The square part is cut into its strongly connected components. Each is
//!    a block that must be solved together; between blocks the dependence
//!    runs one way, so they can be solved in order, each with the earlier
//!    ones already known.
//!
//! This is the structure of the equations, not their values. Two equations
//! can say the same thing while touching the same unknowns, which only the
//! numbers reveal; the solver that uses this plan checks each block's rank
//! and falls back to solving everything at once when one is deficient.
//!
//! Nothing here recurses: the searches keep their own stacks and queues.

use std::collections::VecDeque;

/// Equations and the unknowns to solve them for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Block {
    pub rows: Vec<usize>,
    pub vars: Vec<usize>,
}

/// The order to solve a system in: the over-determined part, then each
/// square block, then the under-determined part.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub over: Block,
    pub square: Vec<Block>,
    pub under: Block,
}

/// A one-to-one pairing of rows with unknowns, as large as can be.
struct Matching {
    var_of: Vec<Option<usize>>,
    row_of: Vec<Option<usize>>,
}

/// A maximum matching, by breadth-first search for augmenting paths.
fn matching(touches: &[Vec<usize>], vars: usize) -> Matching {
    let mut m = Matching { var_of: vec![None; touches.len()], row_of: vec![None; vars] };
    // `seen[v] == start + 1` marks `v` as visited in the search from `start`.
    let mut seen = vec![0usize; vars];
    let mut via = vec![0usize; vars];
    for start in 0..touches.len() {
        let mut queue = VecDeque::from([start]);
        let mut free = None;
        'search: while let Some(row) = queue.pop_front() {
            for &v in &touches[row] {
                if seen[v] == start + 1 {
                    continue;
                }
                seen[v] = start + 1;
                via[v] = row;
                match m.row_of[v] {
                    Some(taken_by) => queue.push_back(taken_by),
                    None => {
                        free = Some(v);
                        break 'search;
                    }
                }
            }
        }
        // Walk the path back, giving each row the unknown it was reached by.
        let mut next = free;
        while let Some(v) = next {
            let row = via[v];
            next = m.var_of[row].filter(|_| row != start);
            m.var_of[row] = Some(v);
            m.row_of[v] = Some(row);
        }
    }
    m
}

/// The rows and unknowns reached from the unmatched unknowns: from an
/// unknown to every row that touches it, from a row to the unknown it is
/// matched with. Returns (row is reached, unknown is reached).
fn under_part(touches: &[Vec<usize>], m: &Matching) -> (Vec<bool>, Vec<bool>) {
    let mut rows_touching: Vec<Vec<usize>> = vec![Vec::new(); m.row_of.len()];
    for (row, vars) in touches.iter().enumerate() {
        for &v in vars {
            rows_touching[v].push(row);
        }
    }
    let mut row_in = vec![false; touches.len()];
    let mut var_in = vec![false; m.row_of.len()];
    let mut queue: VecDeque<usize> =
        (0..m.row_of.len()).filter(|v| m.row_of[*v].is_none()).collect();
    for &v in &queue {
        var_in[v] = true;
    }
    while let Some(v) = queue.pop_front() {
        for &row in &rows_touching[v] {
            if row_in[row] {
                continue;
            }
            row_in[row] = true;
            if let Some(w) = m.var_of[row].filter(|w| !var_in[*w]) {
                var_in[w] = true;
                queue.push_back(w);
            }
        }
    }
    (row_in, var_in)
}

/// The rows and unknowns reached from the unmatched rows: from a row to
/// every unknown it touches, from an unknown to the row it is matched with.
fn over_part(touches: &[Vec<usize>], m: &Matching) -> (Vec<bool>, Vec<bool>) {
    let mut row_in = vec![false; touches.len()];
    let mut var_in = vec![false; m.row_of.len()];
    let mut queue: VecDeque<usize> =
        (0..touches.len()).filter(|r| m.var_of[*r].is_none()).collect();
    for &row in &queue {
        row_in[row] = true;
    }
    while let Some(row) = queue.pop_front() {
        for &v in &touches[row] {
            if var_in[v] {
                continue;
            }
            var_in[v] = true;
            if let Some(next) = m.row_of[v].filter(|r| !row_in[*r]) {
                row_in[next] = true;
                queue.push_back(next);
            }
        }
    }
    (row_in, var_in)
}

/// Strongly connected components of a graph, each after every component it
/// can reach (Tarjan's algorithm with its own stack). `nodes` are the nodes
/// to cover; `edges[n]` lists where `n` leads.
fn components(nodes: &[usize], edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNSEEN: usize = usize::MAX;
    let mut order = vec![UNSEEN; edges.len()];
    let mut low = vec![0usize; edges.len()];
    let mut on_path = vec![false; edges.len()];
    let mut path: Vec<usize> = Vec::new();
    let mut out = Vec::new();
    let mut clock = 0;
    for &root in nodes {
        if order[root] != UNSEEN {
            continue;
        }
        // Each frame is a node and how many of its edges have been followed.
        let mut frames = vec![(root, 0usize)];
        while let Some(&(n, followed)) = frames.last() {
            if followed == 0 {
                (order[n], low[n]) = (clock, clock);
                clock += 1;
                path.push(n);
                on_path[n] = true;
            }
            if let Some(&to) = edges[n].get(followed) {
                if let Some(frame) = frames.last_mut() {
                    frame.1 += 1;
                }
                if order[to] == UNSEEN {
                    frames.push((to, 0));
                } else if on_path[to] {
                    low[n] = low[n].min(order[to]);
                }
                continue;
            }
            frames.pop();
            if let Some(&(parent, _)) = frames.last() {
                low[parent] = low[parent].min(low[n]);
            }
            if low[n] == order[n] {
                let mut component = Vec::new();
                while let Some(member) = path.pop() {
                    on_path[member] = false;
                    component.push(member);
                    if member == n {
                        break;
                    }
                }
                component.sort_unstable();
                out.push(component);
            }
        }
    }
    out
}

/// The rows a maximum matching leaves without an unknown of their own:
/// equations the system has more of than it needs. Which rows these are is a
/// choice among equals; how many is not.
pub fn spare_rows(touches: &[Vec<usize>], vars: usize) -> Vec<usize> {
    let m = matching(touches, vars);
    (0..touches.len()).filter(|r| m.var_of[*r].is_none()).collect()
}

/// The order to solve in. `touches[r]` lists the unknowns row `r` involves;
/// unknowns are numbered below `vars`.
pub fn plan(touches: &[Vec<usize>], vars: usize) -> Plan {
    assert!(touches.iter().flatten().all(|v| *v < vars), "a row touches an unknown out of range");
    let m = matching(touches, vars);
    let (under_rows, under_vars) = under_part(touches, &m);
    let (over_rows, over_vars) = over_part(touches, &m);
    let pick = |flags: &[bool]| (0..flags.len()).filter(|i| flags[*i]).collect::<Vec<usize>>();
    let square_row = |r: usize| !under_rows[r] && !over_rows[r];
    // A square row leads to the rows that settle the other unknowns it touches.
    let mut edges: Vec<Vec<usize>> = vec![Vec::new(); touches.len()];
    let nodes: Vec<usize> = (0..touches.len()).filter(|r| square_row(*r)).collect();
    for &row in &nodes {
        for &v in &touches[row] {
            if let Some(settles) = m.row_of[v].filter(|r| *r != row && square_row(*r)) {
                edges[row].push(settles);
            }
        }
    }
    let square = components(&nodes, &edges)
        .into_iter()
        .map(|rows| {
            let mut vars: Vec<usize> = rows.iter().filter_map(|r| m.var_of[*r]).collect();
            vars.sort_unstable();
            assert_eq!(vars.len(), rows.len(), "a square block has one unknown per row");
            Block { rows, vars }
        })
        .collect();
    let plan = Plan {
        over: Block { rows: pick(&over_rows), vars: pick(&over_vars) },
        square,
        under: Block { rows: pick(&under_rows), vars: pick(&under_vars) },
    };
    let rows = plan.over.rows.len() + plan.under.rows.len();
    let unknowns = plan.over.vars.len() + plan.under.vars.len();
    let in_blocks: usize = plan.square.iter().map(|b| b.rows.len()).sum();
    assert_eq!(rows + in_blocks, touches.len(), "every row is in exactly one part");
    assert_eq!(unknowns + in_blocks, vars, "every unknown is in exactly one part");
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_is_solved_one_link_at_a_time() {
        // x0 = c; x1 from x0; x2 from x1; x3 from x2.
        let touches = vec![vec![0], vec![0, 1], vec![1, 2], vec![2, 3]];
        let p = plan(&touches, 4);
        assert!(p.over.rows.is_empty() && p.under.vars.is_empty());
        let rows: Vec<Vec<usize>> = p.square.iter().map(|b| b.rows.clone()).collect();
        assert_eq!(rows, [vec![0], vec![1], vec![2], vec![3]]);
        let vars: Vec<Vec<usize>> = p.square.iter().map(|b| b.vars.clone()).collect();
        assert_eq!(vars, [vec![0], vec![1], vec![2], vec![3]]);
    }

    #[test]
    fn equations_that_need_each_other_stay_together() {
        // Rows 0 and 1 both involve x0 and x1; row 2 gives x2 from them.
        let touches = vec![vec![0, 1], vec![0, 1], vec![1, 2]];
        let p = plan(&touches, 3);
        assert_eq!(p.square.len(), 2);
        assert_eq!(p.square[0], Block { rows: vec![0, 1], vars: vec![0, 1] });
        assert_eq!(p.square[1], Block { rows: vec![2], vars: vec![2] });
    }

    #[test]
    fn spare_unknowns_and_spare_equations_are_set_apart() {
        // x0 is given twice (over). x1 follows from x0 (square). x2 and x3
        // share one equation (under), and x4 is in none.
        let touches = vec![vec![0], vec![0], vec![0, 1], vec![2, 3]];
        let p = plan(&touches, 5);
        assert_eq!(p.over, Block { rows: vec![0, 1], vars: vec![0] });
        assert_eq!(p.square, [Block { rows: vec![2], vars: vec![1] }]);
        assert_eq!(p.under, Block { rows: vec![3], vars: vec![2, 3, 4] });
    }

    #[test]
    fn a_block_comes_after_everything_it_depends_on() {
        // Deterministic pseudo-random lower-triangular systems: row i touches
        // unknown i and some earlier ones, so each row is its own block and
        // must follow the rows that settle what it touches.
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for size in [1usize, 2, 7, 40, 200] {
            let touches: Vec<Vec<usize>> = (0..size)
                .map(|i| {
                    let mut vars = vec![i];
                    for _ in 0..(next() % 3) {
                        if i > 0 {
                            vars.push(usize::try_from(next() % (i as u64)).unwrap());
                        }
                    }
                    vars.sort_unstable();
                    vars.dedup();
                    vars
                })
                .collect();
            let p = plan(&touches, size);
            assert_eq!(p.square.len(), size);
            let mut settled = vec![false; size];
            for block in &p.square {
                for &v in &touches[block.rows[0]] {
                    assert!(
                        v == block.vars[0] || settled[v],
                        "size {size}: {v} used before settled"
                    );
                }
                settled[block.vars[0]] = true;
            }
        }
    }
}
