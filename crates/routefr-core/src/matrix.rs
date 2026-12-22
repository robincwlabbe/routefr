//! Many-to-many cost matrices on a contraction hierarchy: the bucket
//! algorithm, for several neighboring points at a time.
//!
//! Every target runs a backward upward search (along the edges that enter
//! each node from higher ranks) and leaves, at every node it reaches, an
//! entry `(target, cost from the node to the target)` in that node's
//! *bucket*. Every source then runs a forward upward search: at every node
//! it reaches, the bucket entries give a cost to each of their targets
//! through that node. A cell is the cheapest of these, as the meeting node
//! of a bidirectional query (see [`crate::ch`]).
//!
//! Points close to each other climb through nearly the same nodes. They are
//! sorted by place, then taken 4 to 16 at a time: one search carries a cost
//! for each of them, in one *lane* each, and reads each bucket once for all
//! of them.
//!
//! A node reached at cost `d` while an edge from a higher-ranked node also
//! reached gives it a strictly lower cost is not the meeting node of any
//! cheapest path, so it is neither climbed from nor used (no bucket entry,
//! no bucket scan). Strictly lower: a node reached at its true cost is never
//! dropped, so ties between paths do not change results.
//!
//! One row or one column gives one-to-many and many-to-one. Sources (rows)
//! and targets (columns) are each a set of nodes with a starting cost, as
//! in [`crate::dijkstra::shortest_path`]. Searches are spread over threads.

use std::collections::BinaryHeap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use crate::ch::{ContractionHierarchy, HalfEdge, INFINITY, Weight, pack_cost, unpack};
use crate::dijkstra::Cost;
use crate::graph::NodeId;
use crate::id_map::IdMap;

/// How many points are searched together, among `points` of them: 4, 8 or
/// 16. The more points, the closer the neighbors, and the more nodes their
/// searches share; and few points in wide blocks would leave threads idle.
fn width(points: usize) -> usize {
    match points {
        0..50 => 4,
        50..500 => 8,
        _ => 16,
    }
}

/// Up to this many lanes, a bucket is read once per lane.
const FEW: usize = 3;

/// One cost per point searched together; `INFINITY` where a point does not
/// reach.
type Lanes<const K: usize> = [Weight; K];

/// Where a point starts: nodes, each with a cost.
type Starts<'a> = &'a [(NodeId, Cost)];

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
    let widths = (width(sources.len()), width(targets.len()));
    with_widths(ch, sources, targets, threads, widths)
}

/// [`many_to_many`], with the [`width`] of the searches from the sources and
/// from the targets.
fn with_widths<S>(
    ch: &ContractionHierarchy,
    sources: &[S],
    targets: &[S],
    threads: usize,
    widths: (usize, usize),
) -> CostMatrix
where
    S: AsRef<[(NodeId, Cost)]> + Sync,
{
    let mut matrix = CostMatrix::new(sources.len(), targets.len());
    if sources.is_empty() || targets.is_empty() {
        return matrix;
    }
    let (rows, sources) = by_place(sources);
    let (cols, targets) = by_place(targets);
    let buckets = match widths.1 {
        4 => Buckets::new::<4>(ch, &targets, threads),
        8 => Buckets::new::<8>(ch, &targets, threads),
        _ => Buckets::new::<16>(ch, &targets, threads),
    };
    // The rows of the matrix, in the order of the sources.
    let mut in_place: Vec<_> = matrix.weights.chunks_mut(targets.len()).map(Some).collect();
    let mut rows: Vec<&mut [Weight]> = rows
        .iter()
        .map(|&i| in_place[i as usize].take().expect("each row once"))
        .collect();
    match widths.0 {
        4 => fill::<4>(ch, &sources, &buckets, &mut rows, &cols, threads),
        8 => fill::<8>(ch, &sources, &buckets, &mut rows, &cols, threads),
        _ => fill::<16>(ch, &sources, &buckets, &mut rows, &cols, threads),
    }
    matrix
}

/// The points sorted by place, and the index each had. Places are read from
/// node ids: an import gives neighbors close ids, and with other ids the
/// matrix is the same, only slower.
fn by_place<S: AsRef<[(NodeId, Cost)]>>(points: &[S]) -> (Vec<u32>, Vec<Starts<'_>>) {
    let mut order: Vec<u32> = (0..points.len() as u32).collect();
    let node = |&i: &u32| points[i as usize].as_ref().iter().map(|&(v, _)| v).min();
    order.sort_by_cached_key(node);
    let sorted = order.iter().map(|&i| points[i as usize].as_ref()).collect();
    (order, sorted)
}

/// Computes `rows`, one per source: the cell of target `t` goes to column
/// `cols[t]`.
fn fill<const K: usize>(
    ch: &ContractionHierarchy,
    sources: &[Starts],
    buckets: &Buckets,
    rows: &mut [&mut [Weight]],
    cols: &[u32],
    threads: usize,
) {
    // Blocks of rows, handed out to the threads as they ask.
    let blocks = Mutex::new(sources.chunks(K).zip(rows.chunks_mut(K)));
    on_threads(useful_threads::<K>(threads, sources.len()), |_| {
        let mut search = SharedSearch::<K>::new();
        let mut cells = vec![[INFINITY; K]; cols.len()];
        loop {
            let next = blocks.lock().expect("no thread panics").next();
            let Some((sources, rows)) = next else { break };
            cells.fill([INFINITY; K]);
            search.run(ch, sources, Direction::Forward, |p, costs| {
                buckets.scan(p, costs, &mut cells);
            });
            for (lane, row) in rows.iter_mut().enumerate() {
                for (cell, &col) in cells.iter().zip(cols) {
                    row[col as usize] = cell[lane];
                }
            }
        }
    });
}

/// No more threads than there are blocks of `K` points to hand out.
fn useful_threads<const K: usize>(threads: usize, points: usize) -> usize {
    threads.clamp(1, points.div_ceil(K))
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
    fn new<const K: usize>(ch: &ContractionHierarchy, targets: &[Starts], threads: usize) -> Self {
        // Positions reached from the targets, a block of targets at a time,
        // each block's split by shard.
        let threads = useful_threads::<K>(threads, targets.len());
        let next = AtomicUsize::new(0);
        let search_blocks = || {
            let mut search = SharedSearch::<K>::new();
            let mut mine: Vec<(usize, Vec<Entries>)> = Vec::new();
            loop {
                let b = next.fetch_add(1, Ordering::Relaxed);
                let Some(block) = targets.chunks(K).nth(b) else {
                    return mine;
                };
                let mut entries = vec![Entries::new(); threads];
                search.run(ch, block, Direction::Backward, |p, costs| {
                    let shard = &mut entries[p as usize % threads];
                    for (lane, &d) in costs.iter().enumerate() {
                        if d != INFINITY {
                            shard.push((p, (b * K + lane) as u32, d));
                        }
                    }
                });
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

    /// Improves the cells of each target with the paths through `p`, reached
    /// at `costs`.
    fn scan<const K: usize>(&self, p: u32, costs: &Lanes<K>, cells: &mut [Lanes<K>]) {
        let shard = &self.shards[p as usize % self.shards.len()];
        let Some(b) = shard.bucket.get(p) else { return };
        let range = shard.first[b as usize] as usize..shard.first[b as usize + 1] as usize;
        let entries = shard.targets[range.clone()]
            .iter()
            .zip(&shard.weights[range]);
        // Whole lanes at once are worth it only when several reach `p`.
        if costs.iter().filter(|&&d| d != INFINITY).count() > FEW {
            for (&t, &w) in entries {
                improve(&mut cells[t as usize], costs, w);
            }
        } else {
            for (lane, &d) in costs.iter().enumerate().filter(|&(_, &d)| d != INFINITY) {
                for (&t, &w) in entries.clone() {
                    let cell = &mut cells[t as usize][lane];
                    *cell = (*cell).min(d + w);
                }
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
enum Direction {
    /// From sources, along edges toward higher ranks.
    Forward,
    /// From targets, against edges coming from higher ranks.
    Backward,
}

/// The upward searches of up to `K` points at once.
///
/// Nodes are taken by increasing rank and edges climb to higher ranks, so
/// when a node's turn comes, every path that climbs to it has been counted:
/// its costs are final for all the points together, where a search by
/// increasing cost would take the node once per point. The queue holds
/// positions only, each once.
struct SharedSearch<const K: usize> {
    /// Index in `costs` of each position reached.
    index: IdMap<u32>,
    costs: Vec<Lanes<K>>,
    queue: BinaryHeap<u32>,
}

impl<const K: usize> SharedSearch<K> {
    fn new() -> Self {
        Self {
            index: IdMap::new(),
            costs: Vec::new(),
            queue: BinaryHeap::new(),
        }
    }

    /// Searches from `points`, one lane each; calls `visit` on every
    /// position reached, with its costs, except those that a higher-ranked
    /// node already reached beats.
    ///
    /// # Panics
    /// If a start is not a node.
    fn run(
        &mut self,
        ch: &ContractionHierarchy,
        points: &[Starts],
        direction: Direction,
        mut visit: impl FnMut(u32, &Lanes<K>),
    ) {
        // Forward: edges `v -> u` to higher ranks are climbed, edges
        // `u -> v` from them can beat the cost of `v`. Backward: the reverse.
        let edges = |p| match direction {
            Direction::Forward => (ch.up_edges(p), ch.down_edges(p)),
            Direction::Backward => (ch.down_edges(p), ch.up_edges(p)),
        };
        self.index.clear();
        self.costs.clear();
        self.queue.clear();
        for (lane, starts) in points.iter().enumerate() {
            for &(v, c) in *starts {
                let cost = &mut self.reach(ch.position(v))[lane];
                *cost = (*cost).min(pack_cost(c));
            }
        }
        // Position 0 has the highest rank: the largest comes first.
        while let Some(p) = self.queue.pop() {
            let (climbing, beating) = edges(p);
            let costs = self.unbeaten(p, beating);
            if costs == [INFINITY; K] {
                continue;
            }
            visit(p, &costs);
            for e in climbing {
                improve(self.reach(e.node), &costs, e.weight());
            }
        }
    }

    /// The costs of position `p`, queued if it is new.
    fn reach(&mut self, p: u32) -> &mut Lanes<K> {
        let new = self.costs.len() as u32;
        let i = *self.index.get_or_insert(p, new);
        if i == new {
            self.costs.push([INFINITY; K]);
            self.queue.push(p);
        }
        &mut self.costs[i as usize]
    }

    /// The costs of position `p`, without those that one of the edges
    /// `beating`, from higher ranks, makes strictly lower.
    fn unbeaten(&self, p: u32, beating: &[HalfEdge]) -> Lanes<K> {
        let at = |p| self.index.get(p).map(|i| &self.costs[i as usize]);
        let mut through = [INFINITY; K];
        for e in beating {
            if let Some(costs) = at(e.node) {
                improve(&mut through, costs, e.weight());
            }
        }
        let mut costs = *at(p).expect("a position reached");
        for (d, through) in costs.iter_mut().zip(through) {
            if through < *d {
                *d = INFINITY;
            }
        }
        costs
    }
}

/// Lowers each lane of `cell` to that of `costs` plus `w`.
#[inline]
fn improve<const K: usize>(cell: &mut Lanes<K>, costs: &Lanes<K>, w: Weight) {
    for (cell, &d) in cell.iter_mut().zip(costs) {
        // `INFINITY` stays there.
        *cell = (*cell).min(d.saturating_add(w));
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
            for widths in [(4, 16), (8, 4), (16, 8)] {
                let other = with_widths(&ch, &sources, &targets, threads, widths);
                assert_eq!(other, m, "widths {widths:?}");
            }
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
