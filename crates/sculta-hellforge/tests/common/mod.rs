//! What the tests of the exporter share: reading a `.glb` and posing it.

#![allow(dead_code, clippy::unwrap_used, reason = "helpers of several test programs, each uses some")]

use serde_json::{json, Value};

pub type M = [[f64; 4]; 4];

pub fn mul(a: &M, b: &M) -> M {
    std::array::from_fn(|r| std::array::from_fn(|c| (0..4).map(|i| a[r][i] * b[i][c]).sum()))
}

pub fn list<const N: usize>(v: &Value, or: [f64; N]) -> [f64; N] {
    if v.is_null() { or } else { std::array::from_fn(|i| v[i].as_f64().unwrap()) }
}

pub fn local(n: &Value) -> M {
    let t = list(&n["translation"], [0.0; 3]);
    let [x, y, z, w] = list(&n["rotation"], [0.0, 0.0, 0.0, 1.0]);
    let s = list(&n["scale"], [1.0; 3]);
    let r = [
        [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y - z * w), 2.0 * (x * z + y * w)],
        [2.0 * (x * y + z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z - x * w)],
        [2.0 * (x * z - y * w), 2.0 * (y * z + x * w), 1.0 - 2.0 * (x * x + y * y)],
    ];
    std::array::from_fn(|i| std::array::from_fn(|j| match (i, j) {
        (3, 3) => 1.0,
        (3, _) => 0.0,
        (_, 3) => t[i],
        _ => r[i][j] * s[j],
    }))
}

fn slerp(a: [f64; 4], b: [f64; 4], f: f64) -> [f64; 4] {
    let cos: f64 = (0..4).map(|i| a[i] * b[i]).sum();
    let (b, cos) = if cos < 0.0 { (b.map(|v| -v), -cos) } else { (b, cos) };
    let angle = cos.min(1.0).acos();
    let (u, v) = if angle < 1e-6 { (1.0 - f, f) } else { (((1.0 - f) * angle).sin() / angle.sin(), (f * angle).sin() / angle.sin()) };
    std::array::from_fn(|i| a[i] * u + b[i] * v)
}

pub struct Glb {
    pub json: Value,
    pub bin: Vec<u8>,
}

impl Glb {
    pub fn new(glb: &[u8]) -> Self {
        let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        assert_eq!(u32::from_le_bytes(glb[8..12].try_into().unwrap()) as usize, glb.len());
        let json: Value = serde_json::from_slice(&glb[20..20 + len]).unwrap();
        let bin = glb[28 + len..].to_vec();
        assert_eq!(json["buffers"][0]["byteLength"], bin.len());
        Self { json, bin }
    }

    pub fn nodes(&self) -> &Vec<Value> {
        self.json["nodes"].as_array().unwrap()
    }

    pub fn index(&self, name: &str) -> usize {
        self.nodes().iter().position(|n| n["name"] == name).unwrap_or_else(|| panic!("no node {name}"))
    }

    pub fn node(&self, name: &str) -> &Value {
        &self.nodes()[self.index(name)]
    }

    pub fn parent(&self, i: usize) -> Option<usize> {
        self.nodes().iter().position(|n| n["children"].as_array().is_some_and(|c| c.contains(&json!(i))))
    }

    pub fn parent_name(&self, name: &str) -> &str {
        self.nodes()[self.parent(self.index(name)).unwrap()]["name"].as_str().unwrap()
    }

    pub fn world(&self, name: &str) -> M {
        let mut i = self.index(name);
        let mut m = local(&self.nodes()[i]);
        while let Some(p) = self.parent(i) {
            m = mul(&local(&self.nodes()[p]), &m);
            i = p;
        }
        m
    }

    /// Every node's place, at rest or at a time of a clip.
    pub fn worlds(&self, clip: Option<(&str, f64)>) -> Vec<M> {
        let mut nodes = self.nodes().clone();
        if let Some((name, time)) = clip {
            let all = self.json["animations"].as_array().expect("clips");
            let clip = all.iter().find(|a| a["name"] == name).unwrap_or_else(|| panic!("no clip {name}"));
            for channel in clip["channels"].as_array().unwrap() {
                let sampler = &clip["samplers"][channel["sampler"].as_u64().unwrap() as usize];
                let node = &mut nodes[channel["target"]["node"].as_u64().unwrap() as usize];
                let path = channel["target"]["path"].as_str().unwrap();
                let times: Vec<f64> = self.values::<1>(&sampler["input"]).iter().map(|t| t[0]).collect();
                let next = times.iter().position(|t| *t >= time).unwrap_or(times.len() - 1);
                let (a, b) = (next.saturating_sub(1), next);
                let span = times[b] - times[a];
                let f = if span > 0.0 { ((time - times[a]) / span).clamp(0.0, 1.0) } else { 1.0 };
                node[path] = if path == "rotation" {
                    let keys = self.values::<4>(&sampler["output"]);
                    json!(slerp(keys[a], keys[b], f))
                } else {
                    let keys = self.values::<3>(&sampler["output"]);
                    json!(std::array::from_fn::<f64, 3, _>(|i| keys[a][i] + (keys[b][i] - keys[a][i]) * f))
                };
            }
        }
        (0..nodes.len())
            .map(|mut i| {
                let mut m = local(&nodes[i]);
                while let Some(p) = self.parent(i) {
                    m = mul(&local(&nodes[p]), &m);
                    i = p;
                }
                m
            })
            .collect()
    }

    pub fn values<const N: usize>(&self, accessor: &Value) -> Vec<[f64; N]> {
        let all = self.bytes(accessor, N);
        all.chunks_exact(N).map(|c| std::array::from_fn(|i| f64::from(f32::from_le_bytes(c[i])))).collect()
    }

    /// `JOINTS_0`: four 16 bit numbers per vertex.
    pub fn slots(&self, accessor: &Value) -> Vec<[usize; 4]> {
        assert_eq!(self.json["accessors"][accessor.as_u64().unwrap() as usize]["componentType"], 5123);
        let all = self.bytes(accessor, 2);
        all.chunks_exact(2)
            .map(|c| {
                let b: Vec<u8> = c.iter().flatten().copied().collect();
                std::array::from_fn(|i| usize::from(u16::from_le_bytes([b[2 * i], b[2 * i + 1]])))
            })
            .collect()
    }

    pub fn prim(&self, node: &str) -> &Value {
        let mesh = &self.json["meshes"][self.node(node)["mesh"].as_u64().unwrap() as usize];
        assert_eq!(mesh["primitives"].as_array().unwrap().len(), 1);
        &mesh["primitives"][0]
    }

    pub fn bytes(&self, accessor: &Value, size: usize) -> Vec<[u8; 4]> {
        let acc = &self.json["accessors"][accessor.as_u64().unwrap() as usize];
        let view = &self.json["bufferViews"][acc["bufferView"].as_u64().unwrap() as usize];
        let at = view["byteOffset"].as_u64().unwrap() as usize;
        let count = acc["count"].as_u64().unwrap() as usize * size;
        self.bin[at..at + count * 4].chunks_exact(4).map(|b| b.try_into().unwrap()).collect()
    }

    pub fn floats<const N: usize>(&self, node: &str, attribute: &str) -> Vec<[f64; N]> {
        self.values(&self.prim(node)["attributes"][attribute])
    }

    pub fn triangles(&self, node: &str) -> Vec<[usize; 3]> {
        let all = self.bytes(&self.prim(node)["indices"], 1);
        all.chunks_exact(3).map(|c| std::array::from_fn(|i| u32::from_le_bytes(c[i]) as usize)).collect()
    }

    /// Vertices of a mesh node where the joints put them, back on Z-up axes.
    pub fn placed(&self, node: &str) -> Vec<[f64; 3]> {
        let m = self.world(node);
        self.floats::<3>(node, "POSITION").iter().map(|p| {
            let q: [f64; 3] = std::array::from_fn(|r| (0..3).map(|i| m[r][i] * p[i]).sum::<f64>() + m[r][3]);
            [q[0], -q[2], q[1]]
        }).collect()
    }
}

pub fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    (0..3).map(|i| a[i] * b[i]).sum()
}

pub fn close(a: &[f64], b: &[f64], eps: f64) {
    assert!(a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < eps), "{a:?} is not {b:?}");
}

pub fn bounds(points: &[[f64; 3]]) -> [f64; 6] {
    std::array::from_fn(|i| {
        let axis = points.iter().map(|p| p[i % 3]);
        if i < 3 { axis.fold(f64::INFINITY, f64::min) } else { axis.fold(f64::NEG_INFINITY, f64::max) }
    })
}
