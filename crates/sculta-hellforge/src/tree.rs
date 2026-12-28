//! Triangles sorted into nested boxes, so that a ray finds what it hits without trying them all.

use sculta_core::math::{Aabb, Vec3};

/// A box with at most this many triangles is not split.
const SMALL: usize = 4;
/// Places tried for a cut, per box.
const CUTS: usize = 12;

struct Facet {
    corner: Vec3,
    sides: [Vec3; 2],
    /// Its number for the caller.
    id: usize,
}

struct Node {
    bounds: Aabb,
    /// Triangles of a box that is not split; empty otherwise.
    facets: std::ops::Range<usize>,
    /// The second half. The first one is the next node.
    second: usize,
}

pub struct Tree {
    nodes: Vec<Node>,
    facets: Vec<Facet>,
}

pub fn bounds(points: impl IntoIterator<Item = Vec3>) -> Aabb {
    let mut out = Aabb::empty();
    for p in points {
        out.include(p);
    }
    out
}

fn surface(b: &Aabb) -> f64 {
    let s = b.size();
    s.x * s.y + s.y * s.z + s.z * s.x
}

fn axis(v: Vec3, axis: usize) -> f64 {
    v.to_array()[axis]
}

impl Tree {
    /// `triangles` with their numbers. Leave out those without an area.
    pub fn new(triangles: impl IntoIterator<Item = (usize, [Vec3; 3])>) -> Self {
        let mut items: Vec<(Aabb, Facet)> = triangles
            .into_iter()
            .map(|(id, [a, b, c])| (bounds([a, b, c]), Facet { corner: a, sides: [b - a, c - a], id }))
            .collect();
        let mut nodes = Vec::new();
        if !items.is_empty() {
            split(&mut items, 0, &mut nodes);
        }
        Self { nodes, facets: items.into_iter().map(|(_, facet)| facet).collect() }
    }

    /// Call `found` with the distance and number of every triangle that the ray meets before `far`,
    /// in any order. It returns how far to look from then on.
    pub fn hits(&self, start: Vec3, ray: Vec3, mut far: f64, mut found: impl FnMut(f64, usize) -> f64) {
        let inverse = Vec3::new(1.0 / ray.x, 1.0 / ray.y, 1.0 / ray.z);
        // Each level leaves one box behind at most, and a split takes at least a sixteenth away.
        let mut open = [0_usize; 256];
        let (mut waiting, mut next) = (0, (!self.nodes.is_empty()).then_some(0));
        while let Some(i) = next {
            let node = &self.nodes[i];
            next = None;
            if enters(&node.bounds, start, inverse, far) {
                if node.facets.is_empty() {
                    open[waiting] = node.second;
                    waiting += 1;
                    next = Some(i + 1);
                    continue;
                }
                for facet in &self.facets[node.facets.clone()] {
                    if let Some(t) = facet.hit(start, ray).filter(|t| *t < far) {
                        far = found(t, facet.id);
                    }
                }
            }
            if waiting > 0 {
                waiting -= 1;
                next = Some(open[waiting]);
            }
        }
    }

    /// Call `found` with the number of every triangle whose box is no further than `gap` from
    /// `around`, along each axis.
    pub fn near(&self, around: &Aabb, gap: f64, mut found: impl FnMut(usize)) {
        let mut open: Vec<usize> = (!self.nodes.is_empty()).then_some(0).into_iter().collect();
        while let Some(i) = open.pop() {
            let node = &self.nodes[i];
            if !node.bounds.overlaps(around, gap) {
                continue;
            }
            if node.facets.is_empty() {
                open.extend([node.second, i + 1]);
            }
            for facet in &self.facets[node.facets.clone()] {
                let [a, b] = facet.sides;
                if bounds([facet.corner, facet.corner + a, facet.corner + b]).overlaps(around, gap) {
                    found(facet.id);
                }
            }
        }
    }
}

/// Whether the ray meets the box before `far`.
fn enters(b: &Aabb, start: Vec3, inverse: Vec3, far: f64) -> bool {
    let (x0, x1) = ((b.min.x - start.x) * inverse.x, (b.max.x - start.x) * inverse.x);
    let (y0, y1) = ((b.min.y - start.y) * inverse.y, (b.max.y - start.y) * inverse.y);
    let (z0, z1) = ((b.min.z - start.z) * inverse.z, (b.max.z - start.z) * inverse.z);
    let enter = x0.min(x1).max(y0.min(y1)).max(z0.min(z1)).max(0.0);
    let leave = x0.max(x1).min(y0.max(y1)).min(z0.max(z1)).min(far);
    enter <= leave
}

impl Facet {
    /// How far along the ray it lies. Both sides count.
    fn hit(&self, start: Vec3, ray: Vec3) -> Option<f64> {
        let [a, b] = self.sides;
        let p = ray.cross(b);
        let turn = 1.0 / a.dot(p);
        let s = start - self.corner;
        let u = s.dot(p) * turn;
        if !(-1e-9..=1.0 + 1e-9).contains(&u) {
            return None;
        }
        let q = s.cross(a);
        let v = ray.dot(q) * turn;
        let t = b.dot(q) * turn;
        (v >= -1e-9 && u + v <= 1.0 + 1e-9 && t >= 0.0).then_some(t)
    }
}

/// Add the box of `items`, which start at number `first`, and all boxes inside it.
fn split(items: &mut [(Aabb, Facet)], first: usize, nodes: &mut Vec<Node>) {
    let around = |items: &[(Aabb, Facet)]| bounds(items.iter().flat_map(|(b, _)| [b.min, b.max]));
    let all = around(items);
    let this = nodes.len();
    nodes.push(Node { bounds: all, facets: first..first + items.len(), second: 0 });
    if items.len() <= SMALL {
        return;
    }
    let middles = bounds(items.iter().map(|(b, _)| b.center()));
    let along = (0..3).max_by(|&a, &b| axis(middles.size(), a).total_cmp(&axis(middles.size(), b))).unwrap_or(0);
    let (low, length) = (axis(middles.min, along), axis(middles.size(), along));
    // The cut whose two boxes are hit least, by surface and number of triangles.
    let slot = |b: &Aabb| (((axis(b.center(), along) - low) / length * CUTS as f64) as usize).min(CUTS - 1);
    let mut slots = vec![(Aabb::empty(), 0_usize); CUTS];
    for (b, _) in items.iter() {
        let (bounds, count) = &mut slots[slot(b)];
        bounds.include(b.min);
        bounds.include(b.max);
        *count += 1;
    }
    let cost = |half: &[(Aabb, usize)]| {
        let count: usize = half.iter().map(|(_, n)| n).sum();
        let whole = bounds(half.iter().filter(|(_, n)| *n > 0).flat_map(|(b, _)| [b.min, b.max]));
        (surface(&whole) * count as f64, count)
    };
    let best = (1..CUTS)
        .map(|cut| (cost(&slots[..cut]), cost(&slots[cut..]), cut))
        .filter(|((_, a), (_, b), _)| *a > 0 && *b > 0)
        .min_by(|a, b| (a.0 .0 + a.1 .0).total_cmp(&(b.0 .0 + b.1 .0)));
    // Lopsided cuts would make the tree deep; the middle keeps it shallow.
    let half = match best {
        Some(((_, a), (_, b), cut)) if a.min(b) * 16 >= items.len() => {
            items.sort_by_key(|(b, _)| slot(b) >= cut);
            a
        }
        _ => {
            items.sort_by(|(a, _), (b, _)| axis(a.center(), along).total_cmp(&axis(b.center(), along)));
            items.len() / 2
        }
    };
    nodes[this].facets = 0..0;
    let (left, right) = items.split_at_mut(half);
    split(left, first, nodes);
    nodes[this].second = nodes.len();
    split(right, first + half, nodes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::noise::Random;

    #[test]
    fn a_box_finds_every_triangle_whose_box_it_meets() {
        let mut r = Random::new(5);
        let mut point = |size: f64| Vec3::new(r.next() - 0.5, r.next() - 0.5, r.next() - 0.5) * size;
        let triangles: Vec<[Vec3; 3]> = (0..500)
            .map(|_| {
                let at = point(40.0);
                [at, at + point(6.0), at + point(6.0)]
            })
            .collect();
        let tree = Tree::new(triangles.iter().copied().enumerate());
        for _ in 0..200 {
            let at = point(50.0);
            let around = bounds([at, at + point(10.0)]);
            let mut found = Vec::new();
            tree.near(&around, 0.5, |id| found.push(id));
            found.sort_unstable();
            let one_by_one: Vec<usize> = (0..triangles.len()).filter(|&id| bounds(triangles[id]).overlaps(&around, 0.5)).collect();
            assert_eq!(found, one_by_one);
        }
    }

    #[test]
    fn a_ray_finds_what_trying_every_triangle_finds() {
        let mut r = Random::new(3);
        let mut point = |size: f64| Vec3::new(r.next() - 0.5, r.next() - 0.5, r.next() - 0.5) * size;
        let triangles: Vec<[Vec3; 3]> = (0..700)
            .map(|i| {
                let at = point(40.0);
                // Small ones, and some long slivers.
                let size = if i % 9 == 0 { 40.0 } else { 8.0 };
                [at, at + point(size), at + point(8.0)]
            })
            .collect();
        let tree = Tree::new(triangles.iter().copied().enumerate());
        let mut met = 0;
        for _ in 0..2000 {
            let (start, ray, far) = (point(50.0), point(1.0).normalized(), 30.0);
            let mut all = Vec::new();
            tree.hits(start, ray, far, |_, id| {
                all.push(id);
                far
            });
            all.sort_unstable();
            let one_by_one: Vec<usize> = (0..triangles.len())
                .filter(|&id| {
                    let [a, b, c] = triangles[id];
                    Facet { corner: a, sides: [b - a, c - a], id }.hit(start, ray).is_some_and(|t| t < far)
                })
                .collect();
            assert_eq!(all, one_by_one);
            met += all.len();
        }
        assert!(met > 500, "{met}");
    }

    /// The list of waiting boxes has a fixed length.
    #[test]
    fn triangles_in_one_place_do_not_make_the_tree_deep() {
        let same = [Vec3::ZERO, Vec3::X, Vec3::Y];
        let tree = Tree::new((0..5000).map(|i| (i, same)));
        let mut count = 0;
        tree.hits(Vec3::new(0.2, 0.2, 1.0), Vec3::new(0.0, 0.0, -1.0), 2.0, |_, _| {
            count += 1;
            2.0
        });
        assert_eq!(count, 5000);
    }
}
