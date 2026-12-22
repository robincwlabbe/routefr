//! Costs inside the links: at their intermediate points and at their ends.
//!
//! Most links have no node penalty (traffic signals, gates...): the time to
//! a point is then the same both ways, or matters one way only. Such a link
//! is *plain*, and one time and one distance per point say everything. The
//! others also have an entry in a table, with what is left of the
//! [`ViaCost`] of their points and with the [`EndPenalties`]. On France,
//! that halves these costs: 0.43 GB instead of 0.87, and next to nothing
//! instead of 79 MB for the ends.

use std::ops::Range;

use crate::road_graph::{EndPenalties, ViaCost};

/// What a link that is not plain has besides the times and distances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Detailed {
    pub link: u32,
    /// Where the [`PointDetail`]s of its points start.
    pub first: u32,
    pub ends: EndPenalties,
}

/// The rest of the costs at a point, [`ViaCost::forward_ms`] and the
/// distance aside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointDetail {
    pub backward_ms: u32,
    pub forward_penalty_ms: u32,
    pub backward_penalty_ms: u32,
}

/// The costs inside every link. Points are numbered as in the geometry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct LinkCosts {
    /// Time and distance from the `a` end of the link to each point. The
    /// time is that of the direction the link allows, or of both; forward
    /// if the link is detailed.
    points: Vec<[u32; 2]>,
    /// The links that are not plain, in increasing order.
    detailed: Vec<Detailed>,
    details: Vec<PointDetail>,
    /// Derived, for each 64 links: one bit per link, set if it is in
    /// `detailed`, and the number of links set before them.
    is_detailed: Vec<(u64, u32)>,
}

/// The costs inside one link.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CostsOfLink<'a> {
    points: &'a [[u32; 2]],
    /// Empty for a plain link.
    details: &'a [PointDetail],
    /// Penalties at its ends.
    pub ends: EndPenalties,
    /// The directions it allows.
    directions: [bool; 2],
}

impl CostsOfLink<'_> {
    /// Costs at point `k`.
    pub fn at(&self, k: usize) -> ViaCost {
        let [time, distance_m] = self.points[k];
        match self.details.get(k) {
            None => plain_cost([time, distance_m], self.directions),
            Some(d) => ViaCost {
                forward_ms: time,
                backward_ms: d.backward_ms,
                forward_penalty_ms: d.forward_penalty_ms,
                backward_penalty_ms: d.backward_penalty_ms,
                distance_m,
            },
        }
    }
}

impl LinkCosts {
    /// Packs the costs `costs` at the points and `ends` at the ends of the
    /// links whose points are `first[l]..first[l + 1]`; `directions` says
    /// which of its two directions a link allows.
    pub fn new(
        first: &[u32],
        costs: &[ViaCost],
        ends: &[EndPenalties],
        directions: impl Fn(usize) -> [bool; 2],
    ) -> Self {
        let mut points = Vec::with_capacity(costs.len());
        let (mut detailed, mut details) = (Vec::new(), Vec::new());
        for (link, (range, &ends)) in first.windows(2).zip(ends).enumerate() {
            let costs = &costs[range[0] as usize..range[1] as usize];
            let [forward, backward] = directions(link);
            // The cost a plain link with this time and distance would have.
            let time = |c: &ViaCost| if forward { c.forward_ms } else { c.backward_ms };
            let plain = ends == EndPenalties::default()
                && costs
                    .iter()
                    .all(|c| *c == plain_cost([time(c), c.distance_m], [forward, backward]));
            if plain {
                points.extend(costs.iter().map(|c| [time(c), c.distance_m]));
                continue;
            }
            detailed.push(Detailed {
                link: link as u32,
                first: details.len() as u32,
                ends,
            });
            points.extend(costs.iter().map(|c| [c.forward_ms, c.distance_m]));
            details.extend(costs.iter().map(|c| PointDetail {
                backward_ms: c.backward_ms,
                forward_penalty_ms: c.forward_penalty_ms,
                backward_penalty_ms: c.backward_penalty_ms,
            }));
        }
        Self::from_parts(first, points, detailed, details).expect("built to fit")
    }

    /// The times and distances, the detailed links and their details.
    pub fn parts(&self) -> (&[[u32; 2]], &[Detailed], &[PointDetail]) {
        (&self.points, &self.detailed, &self.details)
    }

    /// The costs from the parts [`Self::parts`] gave, checked to fit the
    /// links whose points are `first[l]..first[l + 1]`.
    pub fn from_parts(
        first: &[u32],
        points: Vec<[u32; 2]>,
        detailed: Vec<Detailed>,
        details: Vec<PointDetail>,
    ) -> Result<Self, &'static str> {
        let links = first.len() - 1;
        if points.len() != first[links] as usize {
            return Err("one cost per geometry point expected");
        }
        if detailed.windows(2).any(|w| w[0].link >= w[1].link)
            || detailed.last().is_some_and(|d| d.link as usize >= links)
        {
            return Err("detailed links are not increasing link numbers");
        }
        let mut is_detailed = vec![(0u64, 0u32); links.div_ceil(64)];
        let mut next = 0;
        for d in &detailed {
            let link = d.link as usize;
            if d.first != next {
                return Err("the details of a link are not where they should be");
            }
            next += first[link + 1] - first[link];
            is_detailed[link / 64].0 |= 1 << (link % 64);
        }
        let mut before = 0;
        for (bits, rank) in &mut is_detailed {
            *rank = before;
            before += bits.count_ones();
        }
        if details.len() != next as usize {
            return Err("one detail per point of a detailed link expected");
        }
        Ok(Self {
            points,
            detailed,
            details,
            is_detailed,
        })
    }

    /// The costs inside link `link`, whose points are `points` and which
    /// allows `directions`.
    pub fn of(&self, link: u32, points: Range<usize>, directions: [bool; 2]) -> CostsOfLink<'_> {
        let (bits, before) = self.is_detailed[link as usize / 64];
        let bit = 1u64 << (link % 64);
        let (details, ends) = if bits & bit == 0 {
            (Default::default(), EndPenalties::default())
        } else {
            let d = &self.detailed[(before + (bits & (bit - 1)).count_ones()) as usize];
            let first = d.first as usize;
            (&self.details[first..first + points.len()], d.ends)
        };
        CostsOfLink {
            points: &self.points[points],
            details,
            ends,
            directions,
        }
    }
}

/// The costs at a point of a plain link: the same time in the directions
/// it allows, 0 in the other.
fn plain_cost([time, distance_m]: [u32; 2], [forward, backward]: [bool; 2]) -> ViaCost {
    ViaCost {
        forward_ms: if forward { time } else { 0 },
        backward_ms: if backward { time } else { 0 },
        distance_m,
        ..ViaCost::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gives_back_the_costs_and_details_only_what_it_must() {
        let cost = |forward_ms, backward_ms, penalties: [u32; 2], distance_m| ViaCost {
            forward_ms,
            backward_ms,
            forward_penalty_ms: penalties[0],
            backward_penalty_ms: penalties[1],
            distance_m,
        };
        let end = |b_forward_ms, a_backward_ms| EndPenalties {
            b_forward_ms,
            a_backward_ms,
        };
        // Links: both ways, one way each, a signal inside, a penalty at an
        // end, no point at all, and times that differ without a penalty.
        let links = [
            (
                vec![cost(1, 1, [0, 0], 2), cost(5, 5, [0, 0], 9)],
                end(0, 0),
                [true, true],
            ),
            (vec![cost(3, 0, [0, 0], 4)], end(0, 0), [true, false]),
            (vec![cost(0, 7, [0, 0], 4)], end(0, 0), [false, true]),
            (
                vec![cost(9, 6, [3, 0], 4), cost(12, 9, [0, 0], 8)],
                end(0, 0),
                [true, true],
            ),
            (vec![cost(4, 6, [0, 0], 4)], end(0, 2), [true, true]),
            (vec![], end(5, 0), [true, false]),
            (vec![], end(0, 0), [true, true]),
            (vec![cost(4, 5, [0, 0], 4)], end(0, 0), [true, true]),
        ];
        let mut first = vec![0u32];
        for (costs, _, _) in &links {
            first.push(first[first.len() - 1] + costs.len() as u32);
        }
        let all: Vec<ViaCost> = links.iter().flat_map(|l| l.0.clone()).collect();
        let ends: Vec<EndPenalties> = links.iter().map(|l| l.1).collect();
        let packed = LinkCosts::new(&first, &all, &ends, |l| links[l].2);
        for (l, (costs, ends, directions)) in links.iter().enumerate() {
            let range = first[l] as usize..first[l + 1] as usize;
            let of = packed.of(l as u32, range, *directions);
            assert_eq!(of.ends, *ends, "link {l}");
            for (k, c) in costs.iter().enumerate() {
                assert_eq!(of.at(k), *c, "link {l}, point {k}");
            }
        }
        let (points, detailed, details) = packed.parts();
        let numbers: Vec<u32> = detailed.iter().map(|d| d.link).collect();
        assert_eq!(numbers, [3, 4, 5, 7]);
        assert_eq!(details.len(), 4);

        let check = |points: &[[u32; 2]], detailed: &[Detailed], details: &[PointDetail]| {
            LinkCosts::from_parts(&first, points.to_vec(), detailed.to_vec(), details.to_vec())
        };
        assert_eq!(check(points, detailed, details).as_ref(), Ok(&packed));
        assert!(check(&points[1..], detailed, details).is_err());
        assert!(check(points, detailed, &details[1..]).is_err());
        assert!(check(points, &detailed[1..], details).is_err());
        let mut twice = detailed.to_vec();
        twice[1] = twice[0];
        assert!(check(points, &twice, details).is_err());
        let mut unknown = detailed.to_vec();
        unknown[3].link = 8;
        assert!(check(points, &unknown, details).is_err());
    }
}
