//! Many-to-many cost matrices on a contraction hierarchy: the bucket
//! algorithm.
//!
//! Every target runs a backward upward search (along the edges that enter
//! each node from higher ranks) and leaves, at every node it settles, an
//! entry `(target, cost from the node to the target)` in that node's
//! *bucket*. Every source then runs a forward upward search: at every node
//! it settles, the bucket entries give a cost to each of their targets
//! through that node. A cell is the cheapest of these, as the meeting node
//! of a bidirectional query (see [`crate::ch`]).
//!
//! Searches run until their queue is empty: upward search spaces are small.
//! They *stall on demand*: a node reached at cost `d` while an edge from a
//! higher-ranked node already reached gives it a strictly lower cost is not
//! the meeting node of any cheapest path, so it is neither expanded nor used
//! (no bucket entry, no bucket scan). Strictly lower: a node reached at its
//! true cost is never stalled, so ties between paths do not change results.
//!
//! One row or one column gives one-to-many and many-to-one. Sources (rows)
//! and targets (columns) are each a set of nodes with a starting cost, as
//! in [`crate::dijkstra::shortest_path`]. Searches are spread over threads.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::ch::{ContractionHierarchy, INFINITY, Weight, pack_cost, unpack};
use crate::dijkstra::Cost;
use crate::graph::NodeId;
use crate::id_map::IdMap;

/// Rows (or columns) a thread takes at a time.
const BLOCK: usize = 16;

/// Costs from each source (row) to each target (column).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostMatrix {
    rows: usize,
    cols: usize,
    /// Packed costs (see [`crate::ch`]), row-major; `INFINITY` where the
    /// target cannot be reached.
    weights: Vec<Weight>,
}

impl CostMatrix {
    /// A matrix of unreachable cells.
    pub fn new(rows: usize, cols: usize) -> Self {
        Self {
            rows,
            cols,
            weights: vec![INFINITY; rows * cols],
        }
    }

    /// Number of rows: the sources.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Number of columns: the targets.
    pub fn cols(&self) -> usize {
        self.cols
    }

    /// Cost from source `row` to target `col`; `None` if unreachable.
    pub fn get(&self, row: usize, col: usize) -> Option<Cost> {
        let w = self.weights[self.index(row, col)];
        (w != INFINITY).then(|| unpack(w))
    }

    /// Sets a cell.
    ///
    /// # Panics
    /// If `cost` does not fit in `u32` milliseconds and meters.
    pub fn set(&mut self, row: usize, col: usize, cost: Option<Cost>) {
        let i = self.index(row, col);
        self.weights[i] = cost.map_or(INFINITY, pack_cost);
    }

    /// Subtracts `offsets[col]` from every reachable cell of each column,
    /// time and distance apart, stopping at zero.
    ///
    /// # Panics
    /// If there is not one offset per column, or one does not fit in `u32`
    /// milliseconds and meters.
    pub fn subtract_columns(&mut self, offsets: &[Cost]) {
        assert_eq!(offsets.len(), self.cols, "one offset per column");
        let offsets: Vec<Weight> = offsets.iter().map(|&c| pack_cost(c)).collect();
        const LOW: Weight = 0xFFFF_FFFF;
        for row in self.weights.chunks_exact_mut(self.cols.max(1)) {
            for (w, &o) in row.iter_mut().zip(&offsets) {
                if *w != INFINITY {
                    let time = (*w >> 32).saturating_sub(o >> 32);
                    let distance = (*w & LOW).saturating_sub(o & LOW);
                    *w = (time << 32) | distance;
                }
            }
        }
    }

    /// Times in milliseconds, row by row; `u32::MAX` where unreachable.
    pub fn times_ms(&self) -> impl Iterator<Item = u32> + '_ {
        self.weights.iter().map(|&w| {
            if w == INFINITY {
                u32::MAX
            } else {
                (w >> 32) as u32
            }
        })
    }

    /// Distances in meters, row by row; `u32::MAX` where unreachable.
    pub fn distances_m(&self) -> impl Iterator<Item = u32> + '_ {
        self.weights.iter().map(|&w| {
            if w == INFINITY {
                u32::MAX
            } else {
                (w & 0xFFFF_FFFF) as u32
            }
        })
    }

    fn index(&self, row: usize, col: usize) -> usize {
        assert!(row < self.rows && col < self.cols, "no cell ({row}, {col})");
        row * self.cols + col
    }
}

/// Cost matrix from `sources` to `targets` on `ch`, with `threads` threads
/// (at least one). Each source and each target is a set of nodes with their
/// starting cost; a cell is the cost of the cheapest path from one node of
/// its source to one node of its target, both starting costs included.
///
/// # Panics
/// If a node is not in the hierarchy, or a starting cost does not fit in
/// `u32` milliseconds and meters.
pub fn many_to_many<S>(
    ch: &ContractionHierarchy,
    sources: &[S],
    targets: &[S],
    threads: usize,
) -> CostMatrix
where
    S: AsRef<[(NodeId, Cost)]> + Sync,
{
    let mut matrix = CostMatrix::new(sources.len(), targets.len());
    if sources.is_empty() || targets.is_empty() {
        return matrix;
    }
    // No more threads than there are blocks to hand out.
    let useful = |n: usize| threads.clamp(1, n.div_ceil(BLOCK));
    let buckets = Buckets::new(ch, targets, useful(targets.len()));

    // Rows, in blocks handed out to the threads as they ask.
    let cols = targets.len();
    {
        let blocks = Mutex::new(matrix.weights.chunks_mut(cols * BLOCK).enumerate());
        on_threads(useful(sources.len()), |_| {
            let mut search = UpwardSearch::new();
            loop {
                let next = blocks.lock().expect("no thread panics").next();
                let Some((b, block)) = next else { break };
                for (k, row) in block.chunks_mut(cols).enumerate() {
                    let source = sources[b * BLOCK + k].as_ref();
                    search.run(ch, source, Direction::Forward, |p, d| {
                        buckets.scan(p, d, row);
                    });
                }
            }
        });
    }
    matrix
}

/// Bucket entries: (position, target, cost from the position to the
/// target).
type Entries = Vec<(u32, u32, Weight)>;

/// For every position settled by the backward search of a target, those
/// targets, with the cost from the position to the target. Sized to what
/// the searches settle, not to the graph: arrays over the nodes of France
/// took 144 MB and 8 ms for each matrix, however small.
///
/// Positions are dealt out to shards, each built by one thread.
struct Buckets {
    shards: Vec<Shard>,
}

/// The buckets of the positions that share a remainder.
struct Shard {
    /// Number of each position's bucket, in the order they were found.
    bucket: IdMap<u32>,
    /// Bucket `b` is `first[b]..first[b + 1]`, by target.
    first: Vec<u32>,
    targets: Vec<u32>,
    weights: Vec<Weight>,
}

impl Buckets {
    fn new<S>(ch: &ContractionHierarchy, targets: &[S], threads: usize) -> Self
    where
        S: AsRef<[(NodeId, Cost)]> + Sync,
    {
        // Positions settled for the targets, a block of targets at a time,
        // each block's split by shard.
        let next = AtomicUsize::new(0);
        let blocks = targets.len().div_ceil(BLOCK);
        let search_blocks = || {
            let mut search = UpwardSearch::new();
            let mut mine: Vec<(usize, Vec<Entries>)> = Vec::new();
            loop {
                let b = next.fetch_add(1, Ordering::Relaxed);
                if b >= blocks {
                    return mine;
                }
                let mut entries = vec![Entries::new(); threads];
                let first = b * BLOCK;
                let block = &targets[first..(first + BLOCK).min(targets.len())];
                for (k, starts) in block.iter().enumerate() {
                    let (t, starts) = (first + k, starts.as_ref());
                    search.run(ch, starts, Direction::Backward, |p, d| {
                        entries[p as usize % threads].push((p, t as u32, d));
                    });
                }
                mine.push((b, entries));
            }
        };
        let mut found: Vec<(usize, Vec<Entries>)> = on_threads(threads, |_| search_blocks())
            .into_iter()
            .flatten()
            .collect();
        // Blocks in target order, so each bucket is sorted by target.
        found.sort_unstable_by_key(|&(b, _)| b);
        let shards = on_threads(threads, |s| {
            Shard::new(found.iter().map(|(_, entries)| &entries[s]))
        });
        Self { shards }
    }

    /// Improves `row` with the paths through `p`, reached at cost `d`.
    fn scan(&self, p: u32, d: Weight, row: &mut [Weight]) {
        let shard = &self.shards[p as usize % self.shards.len()];
        let Some(b) = shard.bucket.get(p) else { return };
        let range = shard.first[b as usize] as usize..shard.first[b as usize + 1] as usize;
        let entries = shard.targets[range.clone()]
            .iter()
            .zip(&shard.weights[range]);
        for (&t, &w) in entries {
            let cell = &mut row[t as usize];
            if d + w < *cell {
                *cell = d + w;
            }
        }
    }
}

impl Shard {
    fn new<'a>(blocks: impl Iterator<Item = &'a Entries> + Clone) -> Self {
        let mut bucket: IdMap<u32> = IdMap::new();
        // Bucket of each entry, then the size of each bucket.
        let mut numbers: Vec<u32> = Vec::with_capacity(blocks.clone().map(Vec::len).sum());
        let mut first = vec![0u32];
        for &(p, _, _) in blocks.clone().flatten() {
            let new = first.len() as u32 - 1;
            let b = *bucket.get_or_insert(p, new);
            if b == new {
                first.push(0);
            }
            first[b as usize + 1] += 1;
            numbers.push(b);
        }
        for b in 1..first.len() {
            first[b] += first[b - 1];
        }
        let mut next = first.clone();
        let mut targets = vec![0; numbers.len()];
        let mut weights = vec![0; numbers.len()];
        for (&b, &(_, t, d)) in numbers.iter().zip(blocks.flatten()) {
            let k = &mut next[b as usize];
            targets[*k as usize] = t;
            weights[*k as usize] = d;
            *k += 1;
        }
        Self {
            bucket,
            first,
            targets,
            weights,
        }
    }
}

/// Runs `work(0)`, `work(1)`... up to `threads` at once, the first on the
/// calling thread, and gives their results in order.
fn on_threads<R: Send>(threads: usize, work: impl Fn(usize) -> R + Sync) -> Vec<R> {
    let work = &work;
    thread::scope(|scope| {
        let others: Vec<_> = (1..threads).map(|k| scope.spawn(move || work(k))).collect();
        let mut results = vec![work(0)];
        results.extend(
            others
                .into_iter()
                .map(|h| h.join().expect("no thread panics")),
        );
        results
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Direction {
    /// From sources, along edges toward higher ranks.
    Forward,
    /// From targets, against edges coming from higher ranks.
    Backward,
}

/// An upward search run to exhaustion, with stall-on-demand. Its costs
/// are in an [`IdMap`], sized to the few thousand nodes a search settles:
/// an array over the graph cost 143 MB per thread and per call on France.
pub(crate) struct UpwardSearch {
    dist: IdMap<Weight>,
    heap: BinaryHeap<Reverse<(Weight, u32)>>,
}

impl UpwardSearch {
    pub(crate) fn new() -> Self {
        Self {
            dist: IdMap::new(),
            heap: BinaryHeap::new(),
        }
    }

    fn dist(&self, v: u32) -> Weight {
        self.dist.get(v).unwrap_or(INFINITY)
    }

    /// Searches from `starts`; calls `visit` on the position of every node
    /// settled and not stalled, with its cost.
    ///
    /// # Panics
    /// If a start is not a node.
    pub(crate) fn run(
        &mut self,
        ch: &ContractionHierarchy,
        starts: &[(NodeId, Cost)],
        direction: Direction,
        mut visit: impl FnMut(u32, Weight),
    ) {
        self.dist.clear();
        self.heap.clear();
        for &(v, c) in starts {
            self.improve(ch.position(v), pack_cost(c));
        }
        while let Some(Reverse((d, v))) = self.heap.pop() {
            if d > self.dist(v) {
                continue;
            }
            // Forward: edges `u -> v` from higher ranks stall, edges
            // `v -> u` to higher ranks are relaxed. Backward: the reverse.
            let (stalling, relaxed) = match direction {
                Direction::Forward => (ch.down_edges(v), ch.up_edges(v)),
                Direction::Backward => (ch.up_edges(v), ch.down_edges(v)),
            };
            let stalled = stalling.iter().any(|e| {
                let du = self.dist.get(e.node);
                du.is_some_and(|du| du + e.weight() < d)
            });
            if stalled {
                continue;
            }
            visit(v, d);
            for e in relaxed {
                self.improve(e.node, d + e.weight());
            }
        }
    }

    fn improve(&mut self, v: u32, d: Weight) {
        let slot = self.dist.get_or_insert(v, INFINITY);
        if d < *slot {
            *slot = d;
            self.heap.push(Reverse((d, v)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dijkstra::shortest_path;
    use crate::graph::{Graph, InputEdge};
    use crate::testutil::Rng;

    fn random_graph(rng: &mut Rng) -> Graph {
        let n = 1 + rng.below(40) as usize;
        let m = rng.below(4 * n as u64 + 1) as usize;
        let edges: Vec<InputEdge> = (0..m)
            .map(|_| InputEdge {
                from: rng.below(n as u64) as NodeId,
                to: rng.below(n as u64) as NodeId,
                // Few distinct values, so that ties are common.
                time_ms: rng.below(6) as u32 * 10,
                distance_m: rng.below(4) as u32 * 7,
            })
            .collect();
        Graph::from_edges(n, &edges).unwrap()
    }

    fn random_starts(rng: &mut Rng, n: usize) -> Vec<(NodeId, Cost)> {
        (0..1 + rng.below(3))
            .map(|_| {
                (
                    rng.below(n as u64) as NodeId,
                    Cost {
                        time_ms: rng.below(3) * 10,
                        distance_m: rng.below(3) * 5,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn matches_reference_dijkstra_on_random_graphs() {
        let mut rng = Rng(0x0123_4567_89AB_CDEF);
        let mut cells = 0;
        for _ in 0..1000 {
            let g = random_graph(&mut rng);
            let ch = ContractionHierarchy::build(&g).unwrap();
            let n = g.num_nodes();
            let rows = rng.below(40) as usize;
            let cols = rng.below(40) as usize;
            let sources: Vec<_> = (0..rows).map(|_| random_starts(&mut rng, n)).collect();
            let targets: Vec<_> = (0..cols).map(|_| random_starts(&mut rng, n)).collect();
            let threads = 1 + rng.below(4) as usize;
            let m = many_to_many(&ch, &sources, &targets, threads);
            assert_eq!((m.rows(), m.cols()), (rows, cols));
            for (i, s) in sources.iter().enumerate() {
                for (j, t) in targets.iter().enumerate() {
                    let expected = shortest_path(&g, s, t).map(|p| p.cost);
                    assert_eq!(m.get(i, j), expected, "cell ({i}, {j})");
                    cells += 1;
                }
            }
        }
        assert!(cells > 300_000, "only {cells} cells");
    }

    #[test]
    fn one_node_per_source_and_target() {
        // 0 -> 1 -> 2 and 2 -> 0, with a shortcut through 1 to find.
        let edges =
            [(0, 1, 10, 1), (1, 2, 20, 2), (2, 0, 5, 3)].map(|(from, to, t, d)| InputEdge {
                from,
                to,
                time_ms: t,
                distance_m: d,
            });
        let g = Graph::from_edges(3, &edges).unwrap();
        let ch = ContractionHierarchy::build(&g).unwrap();
        let nodes: Vec<[(NodeId, Cost); 1]> = (0..3).map(|v| [(v, Cost::ZERO)]).collect();
        let m = many_to_many(&ch, &nodes, &nodes, 2);
        let time = |i, j| m.get(i, j).unwrap().time_ms;
        assert_eq!(time(0, 0), 0);
        assert_eq!(time(0, 2), 30);
        assert_eq!(time(2, 1), 15);
        assert_eq!(time(1, 0), 25);
        assert_eq!(
            m.times_ms().collect::<Vec<_>>(),
            [0, 10, 30, 25, 0, 20, 5, 15, 0]
        );
        assert_eq!(
            m.distances_m().collect::<Vec<_>>(),
            [0, 1, 3, 5, 0, 2, 3, 4, 0]
        );
    }

    #[test]
    fn unreachable_cells_and_empty_shapes() {
        let edges = [InputEdge {
            from: 0,
            to: 1,
            time_ms: 7,
            distance_m: 3,
        }];
        let g = Graph::from_edges(2, &edges).unwrap();
        let ch = ContractionHierarchy::build(&g).unwrap();
        let nodes: Vec<[(NodeId, Cost); 1]> = (0..2).map(|v| [(v, Cost::ZERO)]).collect();
        let m = many_to_many(&ch, &nodes, &nodes, 1);
        assert_eq!(m.get(1, 0), None);
        assert_eq!(m.times_ms().collect::<Vec<_>>(), [0, 7, u32::MAX, 0]);
        let none: Vec<[(NodeId, Cost); 1]> = Vec::new();
        let m = many_to_many(&ch, &none, &nodes, 3);
        assert_eq!((m.rows(), m.cols()), (0, 2));
        let m = many_to_many(&ch, &nodes, &none, 3);
        assert_eq!((m.rows(), m.cols()), (2, 0));
        let mut m = CostMatrix::new(1, 1);
        m.set(0, 0, Some(Cost::ZERO));
        assert_eq!(m.get(0, 0), Some(Cost::ZERO));
    }

    #[test]
    fn subtracting_column_offsets() {
        let cost = |time_ms, distance_m| Cost {
            time_ms,
            distance_m,
        };
        let mut m = CostMatrix::new(2, 2);
        m.set(0, 0, Some(cost(100, 50)));
        m.set(0, 1, Some(cost(7, 9)));
        m.set(1, 0, Some(cost(30, 3)));
        m.subtract_columns(&[cost(20, 5), cost(10, 2)]);
        assert_eq!(m.get(0, 0), Some(cost(80, 45)));
        assert_eq!(m.get(0, 1), Some(cost(0, 7)));
        assert_eq!(m.get(1, 0), Some(cost(10, 0)));
        assert_eq!(m.get(1, 1), None);
        CostMatrix::new(3, 0).subtract_columns(&[]);
    }
}
