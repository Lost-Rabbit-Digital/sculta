//! Loose pieces of the parts, and which of them are the same piece in another place.

use sculta_core::math::Vec3;
use sculta_core::PolyMesh;
use std::collections::HashMap;

/// Two corners of a piece this close to each other are the same corner, as a share of its size.
const SAME: f64 = 1e-4;
/// Corners tried before two pieces count as different, so that round pieces stay cheap.
const TRIES: usize = 200;

/// The faces of `mesh` in connected pieces.
pub fn pieces(mesh: &PolyMesh) -> Vec<Vec<usize>> {
    let mut up: Vec<usize> = (0..mesh.verts.len()).collect();
    fn root(up: &mut [usize], mut v: usize) -> usize {
        while up[v] != v {
            up[v] = up[up[v]];
            v = up[v];
        }
        v
    }
    for face in &mesh.faces {
        for pair in face.verts.windows(2) {
            let (a, b) = (root(&mut up, pair[0]), root(&mut up, pair[1]));
            up[b] = a;
        }
    }
    let mut slots: HashMap<usize, usize> = HashMap::new();
    let mut out: Vec<Vec<usize>> = Vec::new();
    for (f, face) in mesh.faces.iter().enumerate() {
        let Some(&v) = face.verts.first() else { continue };
        let slot = *slots.entry(root(&mut up, v)).or_insert(out.len());
        if slot == out.len() {
            out.push(Vec::new());
        }
        out[slot].push(f);
    }
    out
}

/// A connected piece: corners from 0, and faces with the number of their material (0 for none).
pub struct Piece {
    pub verts: Vec<Vec3>,
    pub faces: Vec<(Vec<usize>, u16)>,
    size: f64,
}

/// Where the faces of a copy are on the piece it equals: per face the other's face, and per
/// corner of the face the corner of that face.
pub type Match = Vec<(usize, Vec<usize>)>;

impl Piece {
    pub fn new(mesh: &PolyMesh, faces: &[usize], materials: &[u16]) -> Self {
        let mut slots: HashMap<usize, usize> = HashMap::new();
        let mut verts = Vec::new();
        let faces = faces
            .iter()
            .map(|&f| {
                let face = &mesh.faces[f];
                let corners = face.verts.iter().map(|&v| {
                    *slots.entry(v).or_insert_with(|| {
                        verts.push(mesh.verts[v]);
                        verts.len() - 1
                    })
                });
                (corners.collect(), materials.get(face.mat_id as usize).copied().unwrap_or(0))
            })
            .collect();
        let low = verts.iter().copied().reduce(Vec3::min).unwrap_or(Vec3::ZERO);
        let high = verts.iter().copied().reduce(Vec3::max).unwrap_or(Vec3::ZERO);
        Self { verts, faces, size: (high - low).len() }
    }

    /// Look for a move, turn or mirroring that lays `self` on `other`, face on face.
    pub fn matches(&self, other: &Self) -> Option<Match> {
        if self.verts.len() != other.verts.len() || self.faces.len() != other.faces.len() || self.size <= 0.0 {
            return None;
        }
        let near = SAME * self.size;
        let grid = Grid::new(&other.verts, near);
        let by_corners: HashMap<Vec<usize>, usize> =
            other.faces.iter().enumerate().map(|(f, (corners, _))| (sorted(corners), f)).collect();
        let (from, mark) = self.rarest_corner()?;
        let mut left = TRIES;
        for (corners, material) in &other.faces {
            if corners.len() != self.faces[mark.face].0.len() || *material != self.faces[mark.face].1 {
                continue;
            }
            for i in 0..corners.len() {
                for mirrored in [false, true] {
                    let Some(to) = Frame::at(&other.verts, corners, i, mirrored) else { continue };
                    if from.sides.iter().zip(to.sides).any(|(a, b)| (a - b).abs() > near) {
                        continue;
                    }
                    if left == 0 {
                        return None;
                    }
                    left -= 1;
                    if let Some(found) = self.laid_on(other, &from, &to, &grid, &by_corners) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    fn laid_on(
        &self,
        other: &Self,
        from: &Frame,
        to: &Frame,
        grid: &Grid,
        by_corners: &HashMap<Vec<usize>, usize>,
    ) -> Option<Match> {
        let moved: Vec<usize> =
            self.verts.iter().map(|&v| grid.nearest(&other.verts, to.out_of(from.into(v)))).collect::<Option<_>>()?;
        self.faces
            .iter()
            .map(|(corners, material)| {
                let corners: Vec<usize> = corners.iter().map(|&v| moved[v]).collect();
                let face = *by_corners.get(&sorted(&corners))?;
                let (own, same) = &other.faces[face];
                if same != material {
                    return None;
                }
                let places = corners.iter().map(|v| own.iter().position(|o| o == v));
                Some((face, places.collect::<Option<_>>()?))
            })
            .collect()
    }

    /// The corner whose sides fewest other corners have, so that few places have to be tried.
    fn rarest_corner(&self) -> Option<(Frame, Mark)> {
        let step = 10.0 * SAME * self.size;
        let mut seen: HashMap<[i64; 3], (usize, Mark)> = HashMap::new();
        for (face, (corners, _)) in self.faces.iter().enumerate() {
            for i in 0..corners.len() {
                if let Some(frame) = Frame::at(&self.verts, corners, i, false) {
                    let mut key = frame.sides.map(|s| (s / step).round() as i64);
                    key[..2].sort_unstable();
                    seen.entry(key).or_insert((0, Mark { face, corner: i })).0 += 1;
                }
            }
        }
        // Of equally rare ones the longest sides, which tell the turn best.
        let (_, (_, mark)) =
            seen.into_iter().min_by_key(|(key, (count, _))| (*count, std::cmp::Reverse(key[0]), *key))?;
        Some((Frame::at(&self.verts, &self.faces[mark.face].0, mark.corner, false)?, mark))
    }
}

struct Mark {
    face: usize,
    corner: usize,
}

fn sorted(corners: &[usize]) -> Vec<usize> {
    let mut out = corners.to_vec();
    out.sort_unstable();
    out
}

/// Axes at a corner of a face: along one side, across it in the face, and out of the face.
struct Frame {
    origin: Vec3,
    axes: [Vec3; 3],
    /// Lengths of the two sides, and between their ends.
    sides: [f64; 3],
}

impl Frame {
    /// `mirrored` reads the face the other way round, as a mirror image has it.
    fn at(verts: &[Vec3], corners: &[usize], i: usize, mirrored: bool) -> Option<Self> {
        let n = corners.len();
        let (mut next, mut last) = (verts[corners[(i + 1) % n]], verts[corners[(i + n - 1) % n]]);
        if mirrored {
            std::mem::swap(&mut next, &mut last);
        }
        let origin = verts[corners[i]];
        let (a, b) = (next - origin, last - origin);
        let out = a.cross(b);
        if out.len() < 0.05 * a.len() * b.len() || out.len_sq() == 0.0 {
            return None;
        }
        let (along, mut out) = (a.normalized(), out.normalized());
        let across = out.cross(along);
        if mirrored {
            // `a` and `b` changed places, so this normal points into the piece.
            out = -out;
        }
        Some(Self { origin, axes: [along, across, out], sides: [a.len(), b.len(), (next - last).len()] })
    }

    fn into(&self, p: Vec3) -> [f64; 3] {
        self.axes.map(|axis| (p - self.origin).dot(axis))
    }

    fn out_of(&self, p: [f64; 3]) -> Vec3 {
        self.axes.iter().zip(p).fold(self.origin, |sum, (axis, along)| sum + *axis * along)
    }
}

/// Points by the cell they are in.
struct Grid {
    cell: f64,
    near: f64,
    cells: HashMap<[i64; 3], Vec<usize>>,
}

impl Grid {
    fn new(points: &[Vec3], near: f64) -> Self {
        let mut out = Self { cell: 4.0 * near, near, cells: HashMap::new() };
        for (i, p) in points.iter().enumerate() {
            out.cells.entry(out.key(*p)).or_default().push(i);
        }
        out
    }

    fn key(&self, p: Vec3) -> [i64; 3] {
        p.to_array().map(|v| (v / self.cell).floor() as i64)
    }

    fn nearest(&self, points: &[Vec3], p: Vec3) -> Option<usize> {
        let (low, high) = (self.key(p - Vec3::splat(self.near)), self.key(p + Vec3::splat(self.near)));
        let mut best = (self.near, None);
        for x in low[0]..=high[0] {
            for y in low[1]..=high[1] {
                for z in low[2]..=high[2] {
                    for &i in self.cells.get(&[x, y, z]).into_iter().flatten() {
                        let d = (points[i] - p).len();
                        if d <= best.0 {
                            best = (d, Some(i));
                        }
                    }
                }
            }
        }
        best.1
    }
}
