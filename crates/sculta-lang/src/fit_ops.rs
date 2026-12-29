//! `fits([...], [...], min=)`: whether every combination of a kit's parts goes together.

use crate::pipeline::Val;
use sculta_core::spatial::misfits;
use sculta_core::{PolyMesh, Scene};
use std::collections::HashMap;
use std::sync::Arc;

const MAX_PAIRS: usize = 100_000;
/// Failing pairs named in the message.
const SHOWN: usize = 12;

/// Whether `name` matches `pattern`, where each `*` stands for any text.
fn matches(pattern: &str, name: &str) -> bool {
    let mut pieces = pattern.split('*');
    let Some(mut rest) = name.strip_prefix(pieces.next().unwrap_or("")) else { return false };
    let tail: Vec<&str> = pieces.collect();
    let Some((last, middle)) = tail.split_last() else { return rest.is_empty() };
    for piece in middle {
        match rest.find(piece) {
            Some(i) => rest = &rest[i + piece.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Parts already collected, so that a name used in two groups is stored once.
struct Parts {
    names: Vec<String>,
    meshes: Vec<Arc<PolyMesh>>,
}

impl Parts {
    fn add(&mut self, scene: &Scene, v: &Val, ctx: &str) -> Result<Vec<usize>, String> {
        let wanted = match v {
            Val::Str(s) => s,
            Val::List(items) => {
                let mut all = Vec::new();
                for v in items {
                    all.extend(self.add(scene, v, ctx)?);
                }
                return Ok(all);
            }
            _ => return Err(format!("{ctx}: name the parts in quotes, as in fits([\"head_1\", \"head_2\"], [\"body_*\"])")),
        };
        let found: Vec<String> =
            if wanted.contains('*') { scene.part_names().into_iter().filter(|n| matches(wanted, n)).collect() } else { vec![wanted.clone()] };
        if found.is_empty() {
            return Err(format!("{ctx}: no part matches '{wanted}'"));
        }
        found
            .into_iter()
            .map(|name| {
                if let Some(i) = self.names.iter().position(|n| *n == name) {
                    return Ok(i);
                }
                let mesh = Arc::clone(scene.get_part(&name).map_err(|e| format!("{ctx}: {e}"))?);
                self.names.push(name);
                self.meshes.push(mesh);
                Ok(self.names.len() - 1)
            })
            .collect()
    }
}

/// Check the groups against each other. An overlap stops a strict build and is a warning otherwise.
pub(crate) fn fits(scene: &mut Scene, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
    let min = kw.get("min").map_or(Ok(0.0), |v| v.as_num(ctx))?;
    if !min.is_finite() || min < 0.0 {
        return Err(format!("{ctx}: min must be 0 or more"));
    }
    if pos.len() < 2 {
        return Err(format!("{ctx}: fits() compares two or more groups, as in fits([\"head_1\", \"head_2\"], [\"body_*\"], min=0.3)"));
    }
    let mut parts = Parts { names: Vec::new(), meshes: Vec::new() };
    let groups = pos.iter().map(|v| parts.add(scene, v, ctx)).collect::<Result<Vec<_>, _>>()?;
    let mut pairs = Vec::new();
    for (i, g) in groups.iter().enumerate() {
        for h in &groups[i + 1..] {
            if g.len().saturating_mul(h.len()) + pairs.len() > MAX_PAIRS {
                return Err(format!("{ctx}: more than {MAX_PAIRS} pairs"));
            }
            pairs.extend(g.iter().flat_map(|&a| h.iter().map(move |&b| (a.min(b), a.max(b)))));
        }
    }
    if let Some(p) = pairs.iter().find(|p| p.0 == p.1) {
        return Err(format!("{ctx}: '{}' is in two groups", parts.names[p.0]));
    }
    pairs.sort_unstable();
    pairs.dedup();
    let meshes: Vec<&PolyMesh> = parts.meshes.iter().map(Arc::as_ref).collect();
    let bad = misfits(&meshes, &pairs, min);
    if bad.is_empty() {
        scene.push_note(format!("fits: OK, {} pairs of {} parts", pairs.len(), meshes.len()));
        return Ok(());
    }
    let mut lines: Vec<String> = bad
        .iter()
        .take(SHOWN)
        .map(|m| {
            let what = match (m.hit, m.overlap) {
                (true, Some(o)) => o.to_string(),
                (true, None) => "overlap (the volume could not be measured)".into(),
                _ => format!("gap {:.4} is below min={min}", m.gap),
            };
            format!("{} / {}: {what}", parts.names[m.a], parts.names[m.b])
        })
        .collect();
    if bad.len() > SHOWN {
        lines.push(format!("and {} more", bad.len() - SHOWN));
    }
    let text = format!("{ctx}: {} of {} pairs do not fit, worst first: {}", bad.len(), pairs.len(), lines.join("; "));
    if scene.strict_manifold {
        return Err(text);
    }
    scene.push_warning(text);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn stars_stand_for_any_text() {
        for (p, n, want) in [("a", "a", true), ("a", "ab", false), ("a*", "ab", true), ("*b", "ab", true), ("a*c*e", "abcde", true), ("a*c*e", "abde", false), ("ab*ba", "aba", false), ("*", "x", true)] {
            assert_eq!(matches(p, n), want, "{p} {n}");
        }
    }
}
