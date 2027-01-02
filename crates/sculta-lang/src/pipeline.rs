//! Sculta-Pipe: Declarative pipeline modeling dialect (`name = prim(...) | op(...)`).
//!
//! Grammar overview:
//!   stmt  := ID '=' expr | expr
//!   expr  := pipe_item ('|' pipe_item)*
//!   item  := call | ID | scalar_expr | tuple | list
//!   call  := ID '(' [arg (',' arg)*] ')'
//!   arg   := [ID '='] expr

use crate::pipe_expr;
use sculta_core::boolean::BoolOp;
use sculta_core::math::{Aabb, Vec3};
use sculta_core::rig::EndTurn;
use sculta_core::selector::{EdgeSelector, FaceSelector};
use sculta_core::{PolyMesh, Scene};
use std::collections::HashMap;
use std::sync::Arc;
use std::f64::consts::PI;

#[derive(Default)]
struct ArgNames {
    pos: Vec<Option<String>>,
    kw: HashMap<String, String>,
}

type ParsedCallArgs = (Vec<Val>, HashMap<String, Val>, ArgNames);

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Ident(String),
    Num(f64),
    Str(String),
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Eq,
    Pipe,
    Plus,
    Minus,
    Star,
    Percent,
    Slash,
    SlashSlash,
    Newline,
    Eof,
}

impl Tok {
    fn describe(&self) -> String {
        match self {
            Tok::Ident(s) => format!("identifier '{s}'"),
            Tok::Num(v) => format!("number '{v}'"),
            Tok::Str(s) => format!("string \"{s}\""),
            Tok::LParen => "'('".into(),
            Tok::RParen => "')'".into(),
            Tok::LBracket => "'['".into(),
            Tok::RBracket => "']'".into(),
            Tok::Comma => "','".into(),
            Tok::Eq => "'='".into(),
            Tok::Pipe => "'|'".into(),
            Tok::Plus => "'+'".into(),
            Tok::Minus => "'-'".into(),
            Tok::Star => "'*'".into(),
            Tok::Percent => "'%'".into(),
            Tok::Slash => "'/'".into(),
            Tok::SlashSlash => "'//'".into(),
            Tok::Newline => "end of line".into(),
            Tok::Eof => "end of input".into(),
        }
    }
}

fn tokenize(src: &str) -> Result<Vec<(Tok, usize)>, String> {
    let mut out = Vec::new();
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut line = 1usize;
    let mut depth = 0i32;

    while i < chars.len() {
        let c = chars[i];
        if c == ' ' || c == '\t' || c == '\r' {
            i += 1;
            continue;
        }
        if c == '\\'
            && i + 1 < chars.len()
            && (chars[i + 1] == '\n'
                || (chars[i + 1] == '\r' && i + 2 < chars.len() && chars[i + 2] == '\n'))
        {
            i += if chars[i + 1] == '\n' { 2 } else { 3 };
            line += 1;
            continue;
        }
        if c == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '\n' {
            // The Newline token belongs to the line it ends, not to the next statement.
            let ended = line;
            line += 1;
            i += 1;
            if depth == 0 {
                // Consume the entire contiguous run of whitespace/newlines/comments in O(N) total
                // time; if the next real character is '|', suppress the newline (multi-line pipe).
                while i < chars.len() {
                    if chars[i] == '\n' {
                        line += 1;
                        i += 1;
                    } else if chars[i] == ' ' || chars[i] == '\t' || chars[i] == '\r' {
                        i += 1;
                    } else if chars[i] == '#' {
                        while i < chars.len() && chars[i] != '\n' {
                            i += 1;
                        }
                    } else {
                        break;
                    }
                }
                if i < chars.len() && chars[i] == '|' {
                    continue;
                }
                out.push((Tok::Newline, ended));
            }
            continue;
        }
        match c {
            '(' => {
                depth += 1;
                out.push((Tok::LParen, line));
                i += 1;
            }
            ')' => {
                depth -= 1;
                out.push((Tok::RParen, line));
                i += 1;
            }
            '[' => {
                depth += 1;
                out.push((Tok::LBracket, line));
                i += 1;
            }
            ']' => {
                depth -= 1;
                out.push((Tok::RBracket, line));
                i += 1;
            }
            ',' => {
                out.push((Tok::Comma, line));
                i += 1;
            }
            '=' => {
                out.push((Tok::Eq, line));
                i += 1;
            }
            '|' => {
                out.push((Tok::Pipe, line));
                i += 1;
            }
            '+' => {
                out.push((Tok::Plus, line));
                i += 1;
            }
            '-' => {
                out.push((Tok::Minus, line));
                i += 1;
            }
            '*' => {
                out.push((Tok::Star, line));
                i += 1;
            }
            '/' => {
                if i + 1 < chars.len() && chars[i + 1] == '/' {
                    if depth == 0 && matches!(out.last(), None | Some((Tok::Newline, _))) {
                        return Err(pipe_expr::line_comment_error(line));
                    }
                    out.push((Tok::SlashSlash, line));
                    i += 2;
                } else {
                    out.push((Tok::Slash, line));
                    i += 1;
                }
            }
            '%' => {
                out.push((Tok::Percent, line));
                i += 1;
            }
            ':' if depth == 0 => {
                let start = out
                    .iter()
                    .rposition(|(t, _)| matches!(t, Tok::Newline))
                    .map_or(0, |p| p + 1);
                if matches!(
                    out.get(start..start + 3),
                    Some([(Tok::Ident(f), _), (Tok::Ident(_), _), (Tok::Ident(inkw), _)])
                        if f == "for" && inkw == "in"
                ) {
                    return Err(pipe_expr::statement_for_error(line));
                }
                return Err(format!("line {line}: unexpected character ':'"));
            }
            ';' => {
                out.push((Tok::Newline, line));
                i += 1;
            }
            '"' | '\'' => {
                let q = c;
                let start_line = line;
                i += 1;
                let mut s = String::new();
                while i < chars.len() && chars[i] != q {
                    if chars[i] == '\n' {
                        line += 1;
                    }
                    s.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    return Err(format!("line {start_line}: unterminated string literal"));
                }
                i += 1;
                out.push((Tok::Str(s), start_line));
            }
            c if c.is_ascii_digit()
                || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()) =>
            {
                let start = i;
                while i < chars.len()
                    && (chars[i].is_ascii_digit()
                        || chars[i] == '.'
                        || chars[i] == 'e'
                        || chars[i] == 'E'
                        || ((chars[i] == '+' || chars[i] == '-')
                            && i > start
                            && (chars[i - 1] == 'e' || chars[i - 1] == 'E')))
                {
                    i += 1;
                }
                let s: String = chars[start..i].iter().collect();
                let v: f64 = s
                    .parse()
                    .map_err(|_| format!("line {line}: invalid number '{s}'"))?;
                // `1e999` parses fine but overflows to inf, which would leak into geometry and exports.
                if !v.is_finite() {
                    return Err(format!(
                        "line {line}: non-finite number '{s}' (out of range)"
                    ));
                }
                out.push((Tok::Num(v), line));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                let s: String = chars[start..i].iter().collect();
                out.push((Tok::Ident(s), line));
            }
            _ => return Err(format!("line {line}: unexpected character '{c}'")),
        }
    }
    out.push((Tok::Eof, line));
    Ok(out)
}

#[derive(Debug, Clone)]
pub(crate) enum Val {
    Num(f64),
    Bool(bool),
    Str(String),
    /// A selector is string-like, but numeric errors should distinguish x from "x".
    BareAxis(String),
    List(Vec<Val>),
    /// Shared with the scene part and the variable it came from, so reading a part into a
    /// boolean costs no copy of its mesh.
    Mesh(Arc<PolyMesh>),
}

impl Val {
    pub(crate) fn as_num(&self, ctx: &str) -> Result<f64, String> {
        match self {
            Val::Num(n) => Ok(*n),
            Val::BareAxis(s) => Err(format!(
                "{ctx}: expected number, got axis name '{s}' (assign a number to '{s}' before use)"
            )),
            _ => Err(format!("{ctx}: expected number")),
        }
    }
    pub(crate) fn as_bool(&self, ctx: &str) -> Result<bool, String> {
        match self {
            Val::Bool(b) => Ok(*b),
            Val::Num(n) => Ok(*n != 0.0),
            _ => Err(format!("{ctx}: expected bool")),
        }
    }
    pub(crate) fn as_str(&self, ctx: &str) -> Result<&str, String> {
        match self {
            Val::Str(s) | Val::BareAxis(s) => Ok(s.as_str()),
            _ => Err(format!("{ctx}: expected string")),
        }
    }
    pub(crate) fn as_pivot(&self, ctx: &str) -> Result<sculta_core::Pivot, String> {
        if let Val::List(_) = self {
            let p = self.as_vec3(ctx)?;
            Ok(sculta_core::Pivot::Point([p.x, p.y, p.z]))
        } else {
            sculta_core::Pivot::parse(self.as_str(ctx)?).map_err(|e| format!("{ctx}: {e}"))
        }
    }
    fn into_concat_text(self, ctx: &str) -> Result<String, String> {
        match self {
            Val::Str(s) => Ok(s),
            Val::Num(n) if n.is_finite() => Ok(pipe_expr::no_negative_zero(n).to_string()),
            _ => Err(format!("{ctx}: expected number")),
        }
    }
    pub(crate) fn as_vec3(&self, ctx: &str) -> Result<Vec3, String> {
        match self {
            Val::List(v) if v.len() == 3 => Ok(Vec3::new(
                v[0].as_num(ctx)?,
                v[1].as_num(ctx)?,
                v[2].as_num(ctx)?,
            )),
            _ => Err(format!("{ctx}: expected 3-tuple (x, y, z)")),
        }
    }
    pub(crate) fn as_rgba(&self, ctx: &str) -> Result<[f32; 4], String> {
        match self {
            Val::List(v) if v.len() == 3 => Ok([
                v[0].as_num(ctx)? as f32,
                v[1].as_num(ctx)? as f32,
                v[2].as_num(ctx)? as f32,
                1.0,
            ]),
            Val::List(v) if v.len() == 4 => Ok([
                v[0].as_num(ctx)? as f32,
                v[1].as_num(ctx)? as f32,
                v[2].as_num(ctx)? as f32,
                v[3].as_num(ctx)? as f32,
            ]),
            _ => Err(format!(
                "{ctx}: expected RGB (r, g, b) or RGBA (r, g, b, a) tuple"
            )),
        }
    }
    pub(crate) fn as_vec3_list(&self, ctx: &str) -> Result<Vec<Vec3>, String> {
        match self {
            // Three elements with no tuple among them can only be one point, so a wrong
            // element is reported as such, wherever it sits.
            Val::List(v)
                if v.len() == 3
                    && (matches!(v[0], Val::Num(_))
                        || !v.iter().any(|e| matches!(e, Val::List(_)))) =>
            {
                Ok(vec![self.as_vec3(ctx)?])
            }
            Val::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(it.as_vec3(ctx)?);
                }
                Ok(out)
            }
            _ => Err(format!("{ctx}: expected (x,y,z) or [(x,y,z), ...]")),
        }
    }
    pub(crate) fn as_vec2_list(&self, ctx: &str) -> Result<Vec<(f64, f64)>, String> {
        match self {
            Val::List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    match it {
                        Val::List(p) if p.len() == 2 => {
                            out.push((p[0].as_num(ctx)?, p[1].as_num(ctx)?));
                        }
                        _ => return Err(format!("{ctx}: expected list of (a, b) pairs")),
                    }
                }
                Ok(out)
            }
            _ => Err(format!("{ctx}: expected list of (a, b) pairs")),
        }
    }
    pub(crate) fn as_mesh(&self, ctx: &str) -> Result<PolyMesh, String> {
        match self {
            Val::Mesh(m) => Ok((**m).clone()),
            _ => Err(format!("{ctx}: expected mesh")),
        }
    }
    fn contains_mesh(&self) -> bool {
        match self {
            Val::Mesh(_) => true,
            Val::List(items) => items.iter().any(Self::contains_mesh),
            _ => false,
        }
    }
    fn mesh_count(&self) -> usize {
        match self {
            Val::Mesh(_) => 1,
            Val::List(items) => items.iter().map(Self::mesh_count).sum(),
            _ => 0,
        }
    }
    /// What copying this value costs: one per value, plus one per 32 bytes of text.
    fn copy_cost(&self) -> usize {
        match self {
            Val::List(items) => 1 + items.iter().map(Self::copy_cost).sum::<usize>(),
            Val::Str(s) | Val::BareAxis(s) => 1 + s.len() / 32,
            _ => 1,
        }
    }
}

const MAX_PARSE_DEPTH: usize = 128;
const MAX_BATCH_POINTS: usize = 512;

/// Every item of a non-empty list as a mesh (a list piped or passed where a mesh is expected).
pub(crate) fn mesh_list(items: Vec<Val>, ctx: &str) -> Result<Vec<PolyMesh>, String> {
    if items.is_empty() {
        return Err(format!("{ctx}: expected mesh, got an empty list"));
    }
    if items.len() > MAX_BATCH_POINTS {
        return Err(format!(
            "{ctx}: list of {} meshes exceeds limit ({MAX_BATCH_POINTS})",
            items.len()
        ));
    }
    let mut out = Vec::with_capacity(items.len());
    for (i, v) in items.into_iter().enumerate() {
        match v {
            Val::Mesh(m) => out.push(Arc::unwrap_or_clone(m)),
            // Lists inside lists (nested comprehensions) flatten.
            Val::List(inner) if !inner.is_empty() => out.extend(mesh_list(inner, ctx)?),
            _ => return Err(format!("{ctx}: expected mesh or list of meshes (item {i} is not a mesh)")),
        }
        if out.len() > MAX_BATCH_POINTS {
            return Err(format!("{ctx}: list of meshes exceeds limit ({MAX_BATCH_POINTS})"));
        }
    }
    Ok(out)
}
// Keep repeated string joins bounded across loops and macro calls in one evaluation.
const MAX_JOIN_BYTES: usize = 16 * 1024 * 1024;
fn mesh_limit(ctx: &str) -> String {
    format!(
        "{ctx}: list of meshes exceeds limit ({MAX_BATCH_POINTS}). \
         For separate copies of one shape, use inst(shape, at=[...])"
    )
}

// Floor for comprehension steps in one evaluation, over all `for` clauses together.
const MAX_TOTAL_COMP_STEPS: usize = 8192;
// Values copied by reading variables in one evaluation: `[pts for i in range(n)]` copies all
// of `pts` every step, so long lists would otherwise cost time and memory in n squared.
const MAX_COPIED_VALUES: usize = 20_000_000;
const MAX_MACRO_DEPTH: usize = 16;

/// Count-like arguments must be whole non-negative integers.
pub(crate) fn whole_count_named(v: f64, param: &str, ctx: &str) -> Result<usize, String> {
    if v.is_finite() && v >= 0.0 && v.fract() == 0.0 && v <= 1.0e9 {
        Ok(v as usize)
    } else {
        Err(format!("{ctx}: {param} must be whole numbers >= 0 (got {v})"))
    }
}

/// Count-like arguments (segs, levels, n, degree) must be whole non-negative integers.
fn whole_count(v: f64, ctx: &str) -> Result<usize, String> {
    whole_count_named(v, "count arguments (segs, levels, n, degree)", ctx)
}

/// Both dialects validate the level before casting it to an integer.
pub(crate) fn make_icosphere(r: f64, level: f64, op_id: u32, ctx: &str) -> Result<PolyMesh, String> {
    use sculta_core::primitives::{icosphere_face_count, MAX_ICOSPHERE_SUBDIV as MAX};
    if !r.is_finite() || r <= 1e-9 {
        return Err(format!("{ctx}: icosphere requires positive radius (r={r})"));
    }
    let subdiv = whole_count_named(level, "icosphere subdivision levels", ctx)?;
    if subdiv > MAX {
        return Err(format!(
            "{ctx}: icosphere subdiv={subdiv} ({} faces) exceeds max subdiv {MAX} ({} faces)",
            icosphere_face_count(subdiv),
            icosphere_face_count(MAX),
        ));
    }
    Ok(sculta_core::primitives::make_icosphere(r, subdiv, op_id))
}

/// Orients a z-axis primitive (cyl/cone/pipe) along `axis=` x, y or z in any case (default z).
/// Any other value is an error, never a silent z.
fn orient_along_axis(m: &mut PolyMesh, axis: Option<&Val>, ctx: &str) -> Result<(), String> {
    match axis {
        None => {}
        Some(Val::Str(s) | Val::BareAxis(s)) => match s.to_lowercase().as_str() {
            "x" => m.rotate_deg(0.0, 90.0, 0.0),
            "y" => m.rotate_deg(90.0, 0.0, 0.0),
            "z" => {}
            _ => return Err(format!("{ctx}: invalid axis '{s}' (use x, y, z)")),
        },
        // A bare x, y or z that names a variable or part arrives here as that value.
        Some(v) => {
            let got = match v {
                Val::Num(n) => n.to_string(),
                Val::Bool(b) => b.to_string(),
                Val::List(_) => "a list".into(),
                _ => "a mesh".into(),
            };
            return Err(format!("{ctx}: invalid axis: got {got}, not x, y or z (quote the axis if a variable or part has that name)"));
        }
    }
    Ok(())
}

fn check_finite(v: f64, ctx: &str) -> Result<f64, String> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(format!("{ctx}: non-finite numeric result ({v})"))
    }
}

/// An (x, y) pair.
pub(crate) fn point2(v: &Val, ctx: &str) -> Result<(f64, f64), String> {
    match v {
        Val::List(l) if l.len() == 2 => Ok((l[0].as_num(ctx)?, l[1].as_num(ctx)?)),
        _ => Err(format!("{ctx}: expected a pair (a, b)")),
    }
}

/// The terrain shaping and colouring ops: flatten, raise, dig and ground_color.
fn ground_op(
    op: &str,
    mesh: &PolyMesh,
    pos: &[Val],
    kw: &HashMap<String, Val>,
    uv_scale: f64,
    ctx: &str,
) -> Result<PolyMesh, String> {
    let slots: &[&str] = match op {
        "flatten" => &["path", "width", "z"],
        "raise" => &["at", "radius", "height"],
        "dig" => &["at", "radius", "depth"],
        _ => &[],
    };
    check_positional_slots(pos.len(), slots, kw, ctx)?;
    let arg = |key: &str| {
        kw.get(key).or_else(|| slots.iter().position(|s| *s == key).and_then(|i| pos.get(i)))
    };
    let need = |key: &str| arg(key).ok_or_else(|| format!("{ctx}: missing argument '{key}'"));
    let num = |key: &str| need(key)?.as_num(ctx);
    let out = match op {
        "flatten" => {
            let path = match need("path")? {
                Val::List(points) => points.iter().map(|p| point2(p, ctx)).collect::<Result<Vec<_>, _>>()?,
                _ => return Err(format!("{ctx}: path is a list of (x, y) points")),
            };
            let width = num("width")?;
            let falloff = kw.get("falloff").map(|v| v.as_num(ctx)).transpose()?.unwrap_or(width);
            sculta_core::terrain::flatten(mesh, &path, width, num("z")?, falloff, uv_scale)
        }
        "raise" | "dig" => {
            let amount = match op {
                "dig" => -num("depth")?,
                _ => kw.get("h").map_or_else(|| num("height"), |v| v.as_num(ctx))?,
            };
            sculta_core::terrain::mound(mesh, point2(need("at")?, ctx)?, num("radius")?, amount, uv_scale)
        }
        _ => {
            let colour = |key: &str, default: [f32; 4]| {
                kw.get(key).map_or(Ok(default), |v| v.as_rgba(ctx))
            };
            let slope = match kw.get("slope") {
                Some(v) => point2(v, ctx)?,
                None => (25.0, 40.0),
            };
            sculta_core::terrain::color_ground(
                mesh,
                colour("low", [0.30, 0.45, 0.18, 1.0])?,
                colour("high", [0.62, 0.66, 0.34, 1.0])?,
                colour("steep", [0.45, 0.40, 0.34, 1.0])?,
                slope,
            )
        }
    };
    out.map_err(|e| format!("{ctx}: {e}"))
}

/// The axis of radial and deform, given by keyword or position: z when absent, else the first
/// letter of a string, as mirror and align read it; the kernel refuses a letter other than x, y or
/// z. Any other value used to mean z.
pub(crate) fn axis_letter(v: Option<&Val>, ctx: &str) -> Result<char, String> {
    let got = match v {
        None => return Ok('z'),
        Some(Val::Str(s) | Val::BareAxis(s)) => {
            return s
                .chars()
                .next()
                .ok_or_else(|| format!("{ctx}: invalid axis '' (use x, y, z)"))
        }
        // A bare x, y or z that names a variable or part arrives here as that value.
        Some(Val::Num(n)) => n.to_string(),
        Some(Val::Bool(b)) => b.to_string(),
        Some(Val::List(_)) => "a list".to_string(),
        Some(Val::Mesh(_)) => "a mesh".to_string(),
    };
    Err(format!("{ctx}: invalid axis: got {got}, not x, y or z (quote the axis if a variable or part has that name)"))
}

/// Result of a new maths function: an error if not finite (as `sqrt`), and `0.0` for `-0.0`.
fn finite_result(v: f64, ctx: &str) -> Result<Val, String> {
    Ok(Val::Num(pipe_expr::no_negative_zero(check_finite(v, ctx)?)))
}

/// SplitMix64 finaliser: every input bit affects every output bit.
fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// A `rand` argument must be a whole number within 2^32. Platform maths (`sin`, `cos`, `atan2`, `pow`)
/// can differ in the last bit between native and WASM; below 2^32 that cannot turn one whole number into
/// another, so such a value passed straight in fails on at least one target (from 2^52 up every double is
/// whole). A whole number computed from it (`round`, a subtraction) can still differ between targets.
/// The message leaves the value out: the targets print it with different digits.
fn rand_arg(v: f64, arg: &str, ctx: &str) -> Result<f64, String> {
    if v.fract() == 0.0 && v.abs() <= 4_294_967_296.0 {
        Ok(v)
    } else {
        Err(format!("{ctx}: {arg} must be a whole number from -2^32 to 2^32, such as a loop index or a literal seed"))
    }
}

/// `rand(i, seed)`: a number in `[0, 1)` fixed by its two arguments. There is no generator state,
/// so the same arguments give the same number on every run and platform, whatever the call order.
fn seeded_rand(i: f64, seed: f64) -> f64 {
    let h = mix64(
        pipe_expr::no_negative_zero(i).to_bits()
            ^ mix64(pipe_expr::no_negative_zero(seed).to_bits()),
    );
    (h >> 11) as f64 / (1u64 << 53) as f64
}

fn edit_distance(a: &str, b: &str) -> usize {
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut curr = vec![0usize; bb.len() + 1];
    for (i, &ca) in ab.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in bb.iter().enumerate() {
            let cost = usize::from(ca != cb);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[bb.len()]
}

/// The first of `keys` given as a keyword, as a number.
fn num_kw(kw: &HashMap<String, Val>, keys: &[&str], ctx: &str) -> Result<Option<f64>, String> {
    keys.iter().find_map(|k| kw.get(*k)).map(|v| v.as_num(ctx)).transpose()
}

fn check_allowed_kwargs(
    kw: &HashMap<String, Val>,
    allowed: &[&str],
    ctx: &str,
) -> Result<(), String> {
    if kw.is_empty() {
        return Ok(());
    }
    let mut unknown: Vec<&str> = kw
        .keys()
        .map(|k| k.as_str())
        .filter(|k| !allowed.contains(k))
        .collect();
    if unknown.is_empty() {
        return Ok(());
    }
    unknown.sort_unstable();
    let first = unknown[0];
    let suggestion = allowed
        .iter()
        .map(|&cand| (edit_distance(first, cand), cand))
        .filter(|&(d, _)| d <= 2)
        .min_by_key(|&(d, _)| d)
        .map(|(_, cand)| format!(" — did you mean '{cand}'?"))
        .unwrap_or_default();
    if allowed.is_empty() {
        Err(format!(
            "{ctx}: unknown keyword argument '{first}' (accepts positional arguments only)"
        ))
    } else {
        Err(format!(
            "{ctx}: unknown keyword argument '{first}'{suggestion} (valid: {})",
            allowed.join(", ")
        ))
    }
}

fn warn_if_clamped(
    scene: &mut Scene,
    op: &str,
    param: &str,
    requested: usize,
    lo: usize,
    hi: usize,
) {
    if requested < lo || requested > hi {
        let clamped = requested.clamp(lo, hi);
        scene.push_warning(format!(
            "{op}: {param}={requested} clamped to {clamped} (supported range {lo}..={hi})"
        ));
    }
}

/// Maximum number of positional arguments each function accepts.
fn max_call_positional(name: &str) -> Option<usize> {
    Some(match name {
        "sqrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "abs" | "deg" | "rad" => 1,
        "atan2" => 2,
        "floor" | "ceil" | "round" => 1,
        "pow" | "rand" => 2,
        "clamp" => 3,
        "len" | "sum" => 1,
        "bezier" => 2,
        "nurbs" | "bspline" => 3,
        "clearance" | "section" => 2,
        "features" | "facts" => 1,
        "checkpoint" | "rollback" | "del" | "remove" | "units" | "unit" => 1,
        "bone" => 4,
        "animal_rig" => 0,
        "bind" => 2,
        "weight" => 6,
        "spring" => 6,
        "pose" | "key" => return None,
        "reach" => 4,
        "reach_key" => 5,
        "reach_path" => 7,
        "spin" => 5,
        "limit" => 3,
        "motion" => 2,
        "motion_pose" => 3,
        "shape" => 3,
        "undo" => 0,
        "box" => 3,
        "cyl" | "cylinder" | "prism" => 4,
        "cone" | "frustum" => 4,
        "sphere" => 2,
        "icosphere" => 2,
        "torus" => 3,
        "revolve" => 2,
        "arc_tube" => 7,
        "tube" => 3,
        "extrude2d" => 3,
        "pipe" | "hollow_cyl" => 5,
        "loft" => 3,
        "sheet" => 3,
        "mesh" => 2,
        "thread" | "helix" => 5,
        "sweep" => 2,
        "text3d" | "text" => 3,
        "gear" => 5,
        "terrain" => 2,
        "ground_z" => 3,
        "load_scene" | "load_solid" | "load_rig" | "retarget" => 2,
        "load" | "import" => 2,
        "pivot" | "group" => 2,
        "smooth" => 3,
        "flat" => 1,
        "between" => 2,
        "tangents" => 4,
        "decal_anchor" | "anchor" => 6,
        "collider" => 2,
        "fracture" | "split" | "snap_ball" | "snap_socket" => 2,
        "snap_test" => 1,
        "acanthus" | "volute" | "beading" => 2,
        "rosette" => 3,
        "egg_dart" => 4,
        "marker" => 4,
        "style" | "chunk" | "kit" => 1,
        "boards" | "cobbles" | "foliage" | "turned" | "slab" | "limb" | "patch" | "stairs" => 2,
        "timber" | "arch" | "wheel" => 3,
        "window" | "door" | "fence" => 1,
        "gable_roof" | "cloth" => 4,
        _ => return None,
    })
}

/// Whether a boolean's tool, or one of a list of tools, is a `snap_socket()`.
fn has_socket(v: &Val) -> bool {
    match v {
        Val::Mesh(m) => m.faces.iter().any(|f| f.has_tag(sculta_core::joints::SOCKET_TAG)),
        Val::List(items) => items.iter().any(has_socket),
        _ => false,
    }
}

/// Most positional arguments each pipeline op reads (not counting the piped mesh).
fn max_pipe_positional(op_name: &str) -> Option<usize> {
    Some(match op_name {
        "add" | "union" | "cut" | "sub" | "diff" | "intersect" => 1,
        "bevel" => 3,
        "shell" | "extrude" | "subsurf" | "subdiv" => 2,
        "inset" => 3,
        "move" | "translate" | "rot" | "rotate" | "scale" => 3,
        "color" => 4,
        "align_z0" => 1,
        "align" => 3,
        "on" | "place_on" => 2,
        "mat" | "material" => 5,
        "mirror" => 2,
        "pattern_linear" | "array" | "pattern_radial" | "radial" => 3,
        "decimate" | "lod" | "remesh" | "group" => 1,
        "hull" => 0,
        "flat" => 0,
        "pivot" | "wrap" => 1,
        "smooth" | "unwrap" | "uv" => 2,
        "retopo" => 1,
        "uv_project" => 2,
        "tangents" => 3,
        "decal_anchor" | "anchor" => 6,
        "vcolor" | "bake_color" => 1,
        "solidify" | "deform" | "bisect" => 3,
        "blend" | "offset" | "paint" => 1,
        "flatten" | "raise" | "dig" => 3,
        "ground_color" => 0,
        "layer" | "mask" | "decal" | "lettering" | "line" | "settle" => 1,
        _ => return None,
    })
}

/// The colour, metallic, roughness and opacity given to a layer.
fn layer_look(layer: &mut sculta_core::layers::Layer, kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
    let share = |keys: &[&str], usual: f32| -> Result<f32, String> {
        let Some(v) = keys.iter().find_map(|k| kw.get(*k)) else { return Ok(usual) };
        let v = v.as_num(ctx)?;
        if (0.0..=1.0).contains(&v) { Ok(v as f32) } else { Err(format!("{ctx}: {}={v} must be 0 to 1", keys[0])) }
    };
    layer.metallic = share(&["metallic", "m"], layer.metallic)?;
    layer.roughness = share(&["roughness", "r"], layer.roughness)?;
    layer.opacity = share(&["opacity"], 1.0)?;
    if let Some(v) = kw.get("color") {
        let rgba = v.as_rgba(ctx)?;
        layer.color = [rgba[0], rgba[1], rgba[2]].map(|c| c.clamp(0.0, 1.0));
    }
    Ok(())
}

fn atlas_size(kw: &HashMap<String, Val>, ctx: &str) -> Result<Option<u32>, String> {
    let Some(n) = kw.get("atlas").map(|v| v.as_num(ctx)).transpose()? else { return Ok(None) };
    if ![128.0, 256.0, 512.0, 1024.0, 2048.0, 4096.0].contains(&n) {
        return Err(format!("{ctx}: atlas={n} must be 128, 256, 512, 1024, 2048 or 4096"));
    }
    Ok(Some(n as u32))
}

fn mask_op(mesh: &mut PolyMesh, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
    use sculta_core::layers::{LayerMask, MASKS};
    let known = || format!("known masks: {}", MASKS.join(", "));
    let name = kw.get("name").or(pos.first()).ok_or_else(|| format!("{ctx}: which? {}", known()))?.as_str(ctx)?;
    if !MASKS.contains(&name) {
        return Err(format!("{ctx}: there is no mask '{name}'; {}", known()));
    }
    let above_0 = |key: &str| -> Result<f32, String> {
        let Some(v) = kw.get(key) else { return Ok(1.0) };
        let v = v.as_num(ctx)?;
        if v > 0.0 && v <= 100.0 { Ok(v as f32) } else { Err(format!("{ctx}: {key}={v} must be above 0, 100 at most")) }
    };
    let seed = kw.get("seed").map(|v| v.as_num(ctx)).transpose()?.unwrap_or(0.0);
    if seed.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&seed) {
        return Err(format!("{ctx}: seed={seed} must be a whole number, 0 or more"));
    }
    let mask = LayerMask {
        name: name.to_string(),
        invert: kw.get("invert").map(|v| v.as_bool(ctx)).transpose()?.unwrap_or(false),
        amount: above_0("amount")?,
        scale: above_0("scale")?,
        seed: seed as u32,
    };
    let only = kw.get("mat").map(|v| v.as_str(ctx)).transpose()?;
    mesh.mask_layer(&mask, only).map_err(|e| format!("{ctx}: {e}"))
}

fn check_positional_count(
    n: usize,
    max: Option<usize>,
    allowed_kw: Option<&[&str]>,
    ctx: &str,
) -> Result<(), String> {
    let Some(max) = max else { return Ok(()) };
    if n <= max {
        return Ok(());
    }
    let kws = match allowed_kw {
        Some(k) if !k.is_empty() => format!("; keywords: {}", k.join(", ")),
        _ => String::new(),
    };
    Err(format!(
        "{ctx}: takes at most {max} positional argument(s), got {n}{kws}"
    ))
}

/// `slots` names the parameter each positional argument fills, in order. Fails when there are more
/// positional arguments than slots, or when a filled slot's parameter is also given by keyword. Such
/// an argument used to be ignored: deform("curve", path=p, "x") warped along z.
fn check_positional_slots(
    n: usize,
    slots: &[&str],
    kw: &HashMap<String, Val>,
    ctx: &str,
) -> Result<(), String> {
    if n > slots.len() {
        return Err(format!(
            "{ctx}: takes at most {} positional argument(s) ({}), got {n}",
            slots.len(),
            slots.join(", ")
        ));
    }
    match slots[..n].iter().find(|s| kw.contains_key(**s)) {
        Some(s) => Err(format!(
            "{ctx}: parameter '{s}' passed both positionally and by keyword (positional order: {})",
            slots.join(", ")
        )),
        None => Ok(()),
    }
}

const CALL_NAMES: &[&str] = &[
    "box",
    "cyl",
    "cylinder",
    "prism",
    "cone",
    "frustum",
    "sphere",
    "icosphere",
    "torus",
    "revolve",
    "arc_tube",
    "tube",
    "extrude2d",
    "pipe",
    "hollow_cyl",
    "loft",
    "sheet",
    "mesh",
    "thread",
    "helix",
    "sweep",
    "text3d",
    "text",
    "gear",
    "terrain",
    "ground_z",
    "load",
    "import",
    "load_scene",
    "load_solid",
    "load_rig",
    "retarget",
    "bezier",
    "nurbs",
    "bspline",
    "clearance",
    "section",
    "fits",
    "features",
    "facts",
    "checkpoint",
    "rollback",
    "undo",
    "units",
    "unit",
    "del",
    "remove",
    "group",
    "bone",
    "animal_rig",
    "bind",
    "weight",
    "spring",
    "pose",
    "key",
    "reach",
    "reach_key",
    "reach_path",
    "spin",
    "limit",
    "motion",
    "motion_pose",
    "shape",
    "inst",
    "instance",
    "between",
    "tangents",
    "decal_anchor",
    "anchor",
    "collider",
    "fracture",
    "split",
    "snap_ball",
    "snap_socket",
    "snap_test",
    "acanthus",
    "volute",
    "rosette",
    "egg_dart",
    "beading",
    "marker",
    "style",
    "chunk",
    "slab",
    "limb",
    "patch",
    "arch",
    "window",
    "door",
    "stairs",
    "wheel",
    "fence",
    "cloth",
    "turned",
    "timber",
    "boards",
    "cobbles",
    "gable_roof",
    "foliage",
    "kit",
    "sqrt",
    "sin",
    "cos",
    "tan",
    "asin",
    "acos",
    "atan",
    "atan2",
    "abs",
    "deg",
    "rad",
    "floor",
    "ceil",
    "round",
    "min",
    "max",
    "clamp",
    "pow",
    "rand",
    "len",
    "sum",
];

const PIPE_OP_NAMES: &[&str] = &[
    "add",
    "union",
    "cut",
    "sub",
    "diff",
    "intersect",
    "bevel",
    "shell",
    "extrude",
    "inset",
    "subsurf",
    "subdiv",
    "move",
    "translate",
    "rot",
    "rotate",
    "scale",
    "align_z0",
    "align",
    "on",
    "place_on",
    "mat",
    "material",
    "color",
    "mirror",
    "pattern_linear",
    "array",
    "pattern_radial",
    "radial",
    "decimate",
    "lod",
    "hull",
    "smooth",
    "flat",
    "solidify",
    "deform",
    "wrap",
    "unwrap",
    "uv",
    "uv_project",
    "retopo",
    "tangents",
    "decal_anchor",
    "anchor",
    "vcolor",
    "bake_color",
    "remesh",
    "bisect",
    "pivot",
    "group",
    "blend",
    "offset",
    "paint",
    "flatten",
    "raise",
    "dig",
    "ground_color",
    "layer",
    "mask",
    "decal",
    "lettering",
    "line",
    "settle",
];

/// Render commands can look like typos for unrelated functions such as `sin`.
const RENDER_SCENE_NAMES: &[&str] = &[
    "camera", "light", "lamp", "sun", "spot", "point_light", "spot_light", "sun_light", "area_light", "env", "sky", "world",
];
const RENDER_SCENE_HINT: &str = " (frame a preview with the native CLI `sculta render --camera frame.json --out preview.png scene.sculta`. \
     Add lights in a renderer such as Jolteon)";

/// " — did you mean 'x'?" for the closest known name, plus the full list of accepted names.
fn unknown_name_hint(name: &str, known: &[&str]) -> String {
    // Meaning beats spelling: `cube` is one edit from `tube`, but it means `box`.
    match crate::repair::synonym(name) {
        Some(crate::repair::Synonym::Rename(k)) => return format!(" (did you mean '{k}'?); accepted: {}", known.join(", ")),
        Some(crate::repair::Synonym::Hint(h)) => return format!(" ({h})"),
        None => {}
    }
    let lower = name.to_lowercase();
    let suggestion = if RENDER_SCENE_NAMES.contains(&lower.as_str()) {
        RENDER_SCENE_HINT.to_string()
    } else {
        let best = known.iter().map(|k| (edit_distance(&lower, k), *k)).min();
        match best {
            Some((d, k)) if d <= 2.max(name.len() / 3) => format!(" (did you mean '{k}'?)"),
            _ => String::new(),
        }
    };
    format!("{suggestion}; accepted: {}", known.join(", "))
}

/// Append a compact 1-line usage signature when a progressive-topic op fails so agents can self-correct without an extra `inspect(topic=...)` turn.
fn attach_topic_usage_hint(name: &str, err: String) -> String {
    if let Some(usage) = crate::op_usage_hint(name) {
        if !err.contains("usage:") {
            return format!("{err} (usage: {usage})");
        }
    }
    err
}

fn is_reserved_constant(name: &str) -> bool {
    matches!(name, "true" | "True" | "false" | "False" | "pi" | "PI")
}

fn is_bare_selector_kw(id: &str) -> bool {
    matches!(
        id,
        "vertical"
            | "horizontal"
            | "top_rim"
            | "bottom_rim"
            | "outer_rim"
            | "rim"
            | "sharp"
            | "seam"
            | "cut_rim"
            | "boundary"
            | "all"
            | "top"
            | "bottom"
            | "front"
            | "back"
            | "left"
            | "right"
            | "sides"
            | "side"
            | "normals"
            | "x"
            | "y"
            | "z"
            | "min"
            | "center"
            | "mid"
            | "max"
    )
}

/// The built-ins a `def` may not take: the language as it began, and the maths functions. Every other
/// built-in came later, when scripts may already have had their own function of that name, so a
/// script's `def` replaces it. Leave new built-ins out of this list.
const CORE_NAMES: &[&str] = &[
    "box", "cyl", "cylinder", "prism", "cone", "frustum", "sphere", "torus", "revolve", "arc_tube",
    "tube", "extrude2d", "pipe", "hollow_cyl", "loft", "sheet", "thread", "helix", "sweep", "text3d",
    "text", "gear", "load", "import", "load_scene", "load_solid", "bezier", "nurbs", "bspline",
    "clearance", "section", "features", "facts", "checkpoint", "rollback", "undo", "units", "unit",
    "del", "remove", "group", "inst", "instance",
    // pipe operations
    "add", "union", "cut", "sub", "diff", "intersect", "bevel", "shell", "extrude", "inset",
    "subsurf", "subdiv", "move", "translate", "rot", "rotate", "scale", "align_z0", "align", "on",
    "place_on", "mat", "material", "color", "mirror", "pattern_linear", "array", "pattern_radial",
    "radial", "decimate", "lod", "smooth", "flat", "solidify", "deform", "unwrap", "uv", "remesh",
    "bisect",
    // maths
    "sqrt", "sin", "cos", "tan", "asin", "acos", "atan", "atan2", "abs", "deg", "rad", "floor",
    "ceil", "round", "min", "max", "clamp", "pow", "rand", "len", "sum",
];

fn is_core_name(name: &str) -> bool {
    CORE_NAMES.contains(&name)
        || matches!(name, "def" | "for" | "in" | "range")
        || is_reserved_constant(name)
}

fn allowed_call_kwargs(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "sqrt" | "sin" | "cos" | "tan" | "asin" | "acos" | "atan" | "abs" | "deg" | "rad" => &["x"],
        "atan2" => &["y", "x"],
        "floor" | "ceil" | "round" => &["x"],
        "min" | "max" => &[],
        "clamp" => &["x", "lo", "hi"],
        "pow" => &["base", "exp"],
        "rand" => &["i", "seed"],
        "len" | "sum" => &["xs", "list"],
        "bezier" => &["points", "pts", "segs", "segments"],
        "nurbs" | "bspline" => &[
            "points", "pts", "degree", "deg", "segs", "segments", "weights",
        ],
        "clearance" => &["a", "b"],
        "fits" => &["min"],
        "section" => &["part", "p", "z"],
        "features" | "facts" => &["part", "p"],
        "checkpoint" | "rollback" | "del" | "remove" => &["name", "tag"],
        "group" => &["path", "name", "parts", "children", "pivot"],
        "inst" | "instance" => &[
            "part", "mesh", "proto", "at", "pos", "rot", "rotate", "scale", "group", "parent",
            "name",
        ],
        "units" | "unit" => &["name", "unit"],
        "bone" => &["name", "parent", "head", "tail", "orient"],
        "bind" => &["part", "bones", "bone", "falloff", "influences", "smooth", "from"],
        "weight" => &["part", "bone", "center", "radius", "strength", "hardness", "mode", "mirror"],
        "animal_rig" => &["spine", "neck", "head", "jaw", "ear", "tail", "front", "back", "wing", "fin", "dorsal"],
        "spring" => &["root", "end", "stiffness", "drag", "gravity", "end_length"],
        "pose" | "key" => &[],
        "reach" => &["pose", "bone", "target", "bend", "chain", "twist", "aim", "up"],
        "reach_key" => &["clip", "time", "bone", "target", "bend", "chain", "twist", "aim", "up"],
        "reach_path" => &["clip", "t0", "t1", "bone", "from", "to", "bend", "fps", "lift"],
        "spin" => &["clip", "bone", "axis", "rpm", "duration", "turns", "start", "from"],
        "limit" => &["bone", "min", "max"],
        "motion" => &["clip", "source", "from", "at", "speed", "start", "end", "mirror", "in_place", "bones"],
        "motion_pose" => &["pose", "source", "t", "from", "mirror", "bones"],
        "shape" => &["name", "part", "mesh", "at", "radius", "move", "hardness"],
        "undo" => &[],
        "box" => &["sx", "x", "w", "width", "sy", "y", "d", "depth", "sz", "z", "h", "height", "rot", "rotate", "at", "center", "z0"],
        "cyl" | "cylinder" | "prism" => &["r", "radius", "h", "height", "len", "length", "segs", "segments", "sides", "axis", "rot", "rotate", "at", "center", "z0"],
        "cone" | "frustum" => &["r0", "r_bot", "r_bottom", "r1", "r_top", "h", "height", "segs", "segments", "axis", "rot", "rotate", "at", "center", "z0"],
        "sphere" => &["r", "radius", "segs", "segments", "rings", "rot", "rotate", "at", "center", "z0"],
        "icosphere" => &["r", "radius", "subdiv", "subdivisions", "level", "levels", "rot", "rotate", "at", "center", "z0"],
        "torus" => &["R", "major", "r", "minor", "segs", "segments", "rings", "rot", "rotate", "at", "center", "z0"],
        "revolve" => &["profile", "points", "pts", "segs", "segments", "rot", "rotate", "at", "center", "z0"],
        "arc_tube" => &["center", "at", "rx", "r_x", "rz", "r_z", "start", "start_deg", "a0", "end", "end_deg", "a1", "r", "tube_r", "radius", "segs", "segments", "arc_segs", "rot", "rotate", "z0"],
        "tube" => &["points", "pts", "r", "radius", "segs", "segments", "closed", "overlap", "up", "rot", "rotate", "at", "center", "z0"],
        "extrude2d" => &["points", "pts", "z0", "z1", "holes", "rot", "rotate", "at", "center"],
        "pipe" | "hollow_cyl" => &["r_out", "ro", "outer", "r", "r_in", "ri", "inner", "h", "height", "len", "length", "segs", "segments", "axis", "rot", "rotate", "at", "center", "z0"],
        "loft" => &["sections", "profiles", "segs", "segments", "thickness", "t", "wall", "align", "exact", "rot", "rotate", "at", "center", "z0"],
        "sheet" => &["rows", "grid", "points", "pts", "thickness", "t", "wall", "wrap_u", "closed", "rot", "rotate", "at", "center", "z0"],
        "mesh" => &["points", "pts", "faces", "rot", "rotate", "at", "center", "z0"],
        "thread" | "helix" => &["r_minor", "r_min", "r_in", "r0", "r", "r_major", "r_maj", "r_out", "r1", "pitch", "p", "turns", "n", "segs", "segments", "rot", "rotate", "at", "center", "z0"],
        "sweep" => &["profile", "path", "closed", "scale", "up", "scale_end", "taper", "twist", "twist_deg", "rot", "rotate", "at", "center", "z0"],
        "text3d" | "text" => &["text", "size", "h", "height", "depth", "d", "t", "rot", "rotate", "at", "center", "z0"],
        "terrain" => &["size", "cells", "noise", "ridged", "seed", "skirt", "heightmap", "heights", "anchor", "reach", "rot", "rotate", "at", "center", "z0"],
        "ground_z" => &["ground", "x", "y"],
        "gear" => &["teeth", "z", "n", "module", "m", "h", "height", "pressure_angle", "pa", "bore", "bore_r", "rot", "rotate", "at", "center", "z0"],
        "load_scene" => &["path", "yup", "frames"],
        "load_solid" => &["path", "yup"],
        "load_rig" => &["path", "parts"],
        "retarget" => &["clip", "from", "name", "map", "feet", "hands"],
        "load" | "import" => &["path", "file", "yup", "rot", "rotate", "at", "center", "z0"],
        "pivot" => &["mode", "at"],
        "smooth" => &["angle", "weighted"],
        "flat" => &[],
        "between" => &["a", "b"],
        "tangents" => &["mode", "origin", "at", "axis"],
        "decal_anchor" | "anchor" => &[
            "part", "name", "size", "at", "origin", "normal", "up", "mode",
        ],
        "collider" => &["part", "mesh", "n", "pieces", "name"],
        "fracture" => &[
            "part", "mesh", "n", "pieces", "seed", "name", "inner", "inner_roughness", "at", "focus", "grain",
            "stretch", "pattern",
        ],
        "split" => &["part", "mesh", "axis", "at", "pins", "pin_r", "pin_h", "clearance", "wall", "name"],
        "snap_ball" | "snap_socket" => &["r", "neck", "neck_r", "slot", "clearance", "lip", "rot", "rotate", "at", "center", "z0"],
        "acanthus" => &["length", "width", "lobes", "fingers", "curl", "thick", "rot", "rotate", "at", "center", "z0"],
        "volute" => &["r", "turns", "width", "depth", "stem", "rot", "rotate", "at", "center", "z0"],
        "rosette" => &["petals", "r", "depth", "rot", "rotate", "at", "center", "z0"],
        "egg_dart" => &["n", "width", "height", "depth", "rot", "rotate", "at", "center", "z0"],
        "beading" => &["n", "r", "reels", "rot", "rotate", "at", "center", "z0"],
        "snap_test" => &["r", "neck", "neck_r", "slot", "clearance", "lip", "step", "rot", "rotate", "at", "center", "z0"],
        "marker" => &["name", "at", "pos", "rot", "rotate", "bone"],
        "style" => &["name"],
        "chunk" => &["size", "mat", "taper", "wobble", "chamfer", "chips", "seed", "rot", "rotate", "at", "center", "z0"],
        "slab" => &["outline", "thick", "holes", "chamfer", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "limb" => &["rings", "sides", "mat", "rot", "rotate", "at", "center", "z0"],
        "patch" => &["size", "points", "shape", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "arch" => &["size", "depth", "n", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "window" => &["size", "shutters", "mat", "pane", "shutter", "seed", "rot", "rotate", "at", "center", "z0"],
        "door" => &["size", "round", "mat", "frame", "metal", "seed", "rot", "rotate", "at", "center", "z0"],
        "stairs" => &["size", "n", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "wheel" => &["r", "width", "spokes", "mat", "spoke", "hub", "seed", "rot", "rotate", "at", "center", "z0"],
        "fence" => &["size", "mat", "rail", "seed", "rot", "rotate", "at", "center", "z0"],
        "cloth" => &["size", "sag", "hem", "stripes", "mat", "stripe", "seed", "rot", "rotate", "at", "center", "z0"],
        "turned" => &["outline", "sides", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "timber" => &["start", "end", "thick", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "boards" | "cobbles" => &["size", "n", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "gable_roof" => &["size", "rise", "over", "rows", "mat", "under", "trim", "seed", "rot", "rotate", "at", "center", "z0"],
        "foliage" => &["r", "squash", "mat", "seed", "rot", "rotate", "at", "center", "z0"],
        "kit" => &["pieces", "shade", "rot", "rotate", "at", "center", "z0"],
        _ => return None,
    })
}

fn allowed_pipe_kwargs(op_name: &str) -> Option<&'static [&'static str]> {
    Some(match op_name {
        "cut" | "sub" | "diff" => &["other", "at", "k", "voxel_size", "voxel"],
        "add" | "union" | "intersect" => &["other", "at"],
        "bevel" => &["edges", "w", "width", "r", "radius", "segs", "segments"],
        "shell" => &["t", "thickness", "wall", "open_top"],
        "extrude" => &["faces", "dist", "d", "along"],
        "inset" => &["faces", "amt", "amount", "depth"],
        "subsurf" | "subdiv" => &["levels", "level", "n", "crease"],
        "move" | "translate" | "rot" | "rotate" | "scale" | "align_z0" | "flat" => &[],
        "color" => &["alpha", "opacity", "a", "faces", "tag"],
        "align" => &["axis", "mode", "val", "to"],
        "on" | "place_on" => &["base", "gap"],
        "mat" | "material" => &[
            "at",
            "radius",
            "mirror",
            "name",
            "color",
            "metallic",
            "m",
            "roughness",
            "r",
            "alpha",
            "opacity",
            "a",
            "emissive",
            "emissive_strength",
            "transmission",
            "ior",
            "double_sided",
            "texture",
            "tile",
            "texture_size",
            "seed",
            "style",
            "faces",
            "tag",
        ],
        "mirror" => &["axis", "union"],
        "pattern_linear" | "array" => &["count", "n", "step", "union"],
        "pattern_radial" | "radial" => &["count", "n", "r", "radius", "axis", "union"],
        "decimate" | "lod" => &["ratio", "faces", "target_faces", "borders"],
        "hull" => &[],
        "smooth" => &["angle", "weighted"],
        "pivot" => &["mode", "at"],
        "solidify" => &["t", "thickness", "offset", "open_top"],
        "wrap" => &["r", "profile", "segs"],
        "deform" => &[
            "mode", "axis", "path", "corners", "angle", "factor", "subdivs", "amount", "scale", "octaves", "seed",
        ],
        "unwrap" | "uv" => &["angle", "margin", "seams", "islands"],
        "uv_project" => &["rect", "faces", "project", "axis", "origin", "rotate", "flip", "fit"],
        "tangents" => &["mode", "origin", "at", "axis"],
        "decal_anchor" | "anchor" => &["name", "size", "at", "origin", "normal", "up", "mode"],
        "vcolor" | "bake_color" => &[
            "color", "low", "high", "axis", "sun", "shadow", "ambient", "steps", "ao", "faces",
            "multiply", "at", "radius", "strength", "hardness", "flat", "mirror",
        ],
        "remesh" => &["voxel_size", "size"],
        "flatten" => &["path", "width", "z", "falloff"],
        "raise" => &["at", "radius", "height", "h"],
        "dig" => &["at", "radius", "depth"],
        "ground_color" => &["low", "high", "steep", "slope"],
        "layer" => &[
            "name", "color", "metallic", "m", "roughness", "r", "opacity", "texture", "tile", "texture_size", "seed", "style",
            "atlas", "mat",
        ],
        "decal" => &[
            "image", "at", "dir", "up", "rot", "size", "depth", "anchor", "color", "metallic", "m", "roughness", "r", "opacity",
            "atlas", "mat",
        ],
        "lettering" => &[
            "text", "at", "dir", "up", "rot", "size", "depth", "font", "color", "metallic", "m", "roughness", "r", "opacity",
            "atlas", "mat",
        ],
        "line" => &[
            "points", "width", "w", "smooth", "color", "metallic", "m", "roughness", "r", "opacity", "atlas", "mat",
        ],
        "settle" => &["sag", "flare", "spread", "lean", "eave"],
        "mask" => &["name", "invert", "amount", "scale", "seed", "mat"],
        "retopo" => &["faces", "iterations", "crease", "quads", "loops", "detail", "denoise", "fill_holes", "min_shell"],
        "bisect" => &["normal", "offset", "clear_inner"],
        "group" => &["path", "name", "pivot"],
        "blend" => &["other", "k", "radius", "smooth", "voxel_size", "voxel"],
        "offset" => &["d", "dist", "distance", "clip", "round", "voxel_size", "voxel"],
        "paint" => &[
            "shape", "at", "dir", "up", "rot", "size", "width", "w", "points", "pts", "sag", "depth",
            "mat", "material", "color", "roughness", "metallic", "emissive", "texture", "atlas",
        ],
        _ => return None,
    })
}

#[derive(Clone)]
struct MacroParam {
    name: String,
    default_range: Option<(usize, usize)>,
}

#[derive(Clone)]
struct MacroDef {
    params: Vec<MacroParam>,
    body_start: usize,
    body_end: usize,
}

struct NameOnlyMaterial {
    line: usize,
    material: sculta_core::Material,
    used: bool,
    other_owner: Option<String>,
}

struct Parser<'a> {
    toks: Vec<(Tok, usize)>,
    pos: usize,
    depth: usize,
    stmts: usize,
    comp_steps: usize,
    copy_values_left: usize,
    join_bytes_left: usize,
    macro_depth: usize,
    macro_calls: usize,
    /// Macro parameters and comprehension variables bound in `vars` right now, each with the
    /// value it covers.
    locals: Vec<(String, Option<Val>)>,
    scene: &'a mut Scene,
    vars: HashMap<String, Val>,
    macros: HashMap<String, MacroDef>,
    last_stmt_bare_selector: Option<(usize, String, String)>,
    current_target: Option<String>,
    /// Line of the statement being evaluated, for errors raised inside macros and lists.
    stmt_line: usize,
    pending_group: Option<(String, Option<sculta_core::Pivot>)>,
    bool_read_depth: usize,
    consumed_reads: Vec<String>,
    refined_reads: Vec<String>,
    invariant_err: Option<crate::LangError>,
    /// First name-only assignment for each material in this evaluation.
    name_only_mats: HashMap<String, NameOnlyMaterial>,
}

#[inline]
fn is_boolean_op(name: &str) -> bool {
    matches!(name, "add" | "union" | "cut" | "sub" | "diff" | "intersect")
}

#[inline]
fn is_inplace_refinement_op(name: &str) -> bool {
    matches!(
        name,
        "bevel"
            | "shell"
            | "extrude"
            | "inset"
            | "subsurf"
            | "subdiv"
            | "mat"
            | "material"
            | "color"
            | "decimate"
            | "lod"
            | "hull"
            | "smooth"
            | "flat"
            | "solidify"
            | "deform"
            | "wrap"
            | "unwrap"
            | "uv"
            | "remesh"
            | "bisect"
            | "offset"
            | "paint"
            | "flatten"
            | "raise"
            | "dig"
            | "ground_color"
            | "layer"
            | "mask"
            | "decal"
            | "lettering"
            | "line"
            | "settle"
    )
}

impl<'a> Parser<'a> {
    /// The images of `mat(..., texture=, tile=, texture_size=, seed=)`. What the images hold is
    /// multiplied by the material's colour, metallic and roughness, so those become 1 unless given.
    fn texture_mat(&mut self, mat: &mut sculta_core::Material, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
        let whole = |key: &str| -> Result<Option<u32>, String> {
            let Some(v) = kw.get(key) else { return Ok(None) };
            let n = v.as_num(ctx)?;
            if n.fract() != 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&n) {
                return Err(format!("{ctx}: {key}={n} must be a whole number, 0 or more"));
            }
            Ok(Some(n as u32))
        };
        let Some(source) = kw.get("texture").map(|v| v.as_str(ctx)).transpose()? else {
            if let Some(key) = ["tile", "texture_size", "seed", "style"].into_iter().find(|k| kw.contains_key(*k)) {
                return Err(format!("{ctx}: {key}= needs texture="));
            }
            return Ok(());
        };
        let given = |keys: &[&str], at: usize| pos.len() > at || keys.iter().any(|k| kw.contains_key(*k));
        let retro = match kw.get("style").map(|v| v.as_str(ctx)).transpose()? {
            None => false,
            Some("retro") => true,
            Some(other) => return Err(format!("{ctx}: style=\"{other}\" is not known; the one style is \"retro\"")),
        };
        let colored = given(&["color"], 1);
        let what = sculta_core::map_files::TextureUse {
            source,
            tile: kw.get("tile").map(|v| v.as_num(ctx)).transpose()?,
            size: whole("texture_size")?.map(|n| n as usize),
            seed: whole("seed")?.unwrap_or(0),
            color: colored.then(|| [mat.color[0], mat.color[1], mat.color[2]]),
            retro,
        };
        let done = self.scene.texture_material(mat, &what).map_err(|e| format!("{ctx}: {e}"))?;
        for note in done.notes {
            self.scene.push_warning(format!("{ctx}: {note}"));
        }
        if mat.base_color_tex.is_some() && (!colored || done.colored) {
            mat.color = [1.0, 1.0, 1.0, mat.color[3]];
        }
        if retro && !given(&["roughness", "r"], 3) {
            mat.roughness = 1.0;
        }
        if mat.metallic_roughness_tex.is_some() {
            if !given(&["metallic", "m"], 2) {
                mat.metallic = 1.0;
            }
            if !given(&["roughness", "r"], 3) {
                mat.roughness = 1.0;
            }
        }
        Ok(())
    }

    fn layer_op(&mut self, mesh: &mut PolyMesh, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
        use sculta_core::layers::{Layer, MATERIALS};
        let name = kw.get("name").or(pos.first()).ok_or_else(|| format!("{ctx}: give the layer a name"))?.as_str(ctx)?;
        let mut layer = match Layer::preset(name) {
            Some(known) => known,
            None if kw.contains_key("color") || kw.contains_key("texture") => {
                Layer { name: name.to_string(), color: [1.0; 3], metallic: 0.0, roughness: 0.5, opacity: 1.0, maps: None, mask: None, mark: None }
            }
            None => {
                let names: Vec<&str> = MATERIALS.iter().map(|m| m.0).collect();
                return Err(format!("{ctx}: '{name}' needs color= or texture=; known without them: {}", names.join(", ")));
            }
        };
        layer_look(&mut layer, kw, ctx)?;
        // Without texture= this only checks that nothing that needs it was given.
        let mut look = sculta_core::Material {
            color: [layer.color[0], layer.color[1], layer.color[2], 1.0],
            metallic: layer.metallic,
            roughness: layer.roughness,
            ..Default::default()
        };
        self.texture_mat(&mut look, &[], kw, ctx)?;
        if kw.contains_key("texture") {
            layer = Layer { opacity: layer.opacity, ..Layer::of(&look, name) };
        }
        let only = kw.get("mat").map(|v| v.as_str(ctx)).transpose()?;
        mesh.add_layer(&layer, atlas_size(kw, ctx)?, only).map_err(|e| format!("{ctx}: {e}"))
    }

    /// `decal()`, `lettering()` and `line()`.
    fn mark_op(&mut self, mesh: &mut PolyMesh, op: &str, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<(), String> {
        use sculta_core::layers::Layer;
        use sculta_core::marks::{smooth_path, Art, Mark, Place};
        const MAX_FILE: usize = 32 << 20;
        let above_0 = |key: &str, v: f64| if v.is_finite() && v > 0.0 { Ok(v) } else { Err(format!("{ctx}: {key}={v} must be above 0")) };
        let first = |key: &str| kw.get(key).or(pos.first()).ok_or_else(|| format!("{ctx}: {key}= is missing"));
        let color = if op == "decal" { [1.0; 3] } else { [0.08, 0.07, 0.07] };
        let mut layer =
            Layer { name: op.to_string(), color, metallic: 0.0, roughness: 0.6, opacity: 1.0, maps: None, mask: None, mark: None };
        layer_look(&mut layer, kw, ctx)?;
        let vec3 = |key: &str, usual: Vec3| kw.get(key).map_or(Ok(usual), |v| v.as_vec3(ctx));

        let mark = if op == "line" {
            let mut points = first("points")?.as_vec3_list(ctx)?;
            if !(2..=MAX_BATCH_POINTS).contains(&points.len()) || points.iter().any(|p| !p.is_finite()) {
                return Err(format!("{ctx}: points= needs 2 to {MAX_BATCH_POINTS} points (x, y, z)"));
            }
            if kw.get("smooth").map(|v| v.as_bool(ctx)).transpose()?.unwrap_or(false) {
                points = smooth_path(&points);
            }
            Mark::Line { width: above_0("width", num_kw(kw, &["width", "w"], ctx)?.unwrap_or(0.01))?, paths: vec![points] }
        } else {
            let (art, half) = if op == "decal" {
                let file = first("image")?.as_str(ctx)?;
                layer.name = file.to_string();
                let data = self.scene.read_asset_bytes(file, MAX_FILE).map_err(|e| format!("{ctx}: {e}"))?.into_owned().into();
                let size = match (kw.get("size"), kw.get("anchor")) {
                    (Some(Val::List(v)), _) if v.len() == 2 => Some([v[0].as_num(ctx)?, v[1].as_num(ctx)?]),
                    (Some(v), _) => Some([v.as_num(ctx)?; 2]),
                    (None, Some(_)) => None,
                    (None, None) => return Err(format!("{ctx}: size= is missing: the longest side, or (width, height)")),
                };
                let size = size.map(|[w, h]| Ok::<_, String>([above_0("size", w)? * 0.5, above_0("size", h)? * 0.5])).transpose()?;
                let fit = !matches!(kw.get("size"), Some(Val::List(_)));
                (Art::Image { data, fit }, size.map(|[w, h]| [w, h, w.max(h)]))
            } else {
                let text = first("text")?.as_str(ctx)?.replace("\\n", "\n");
                if text.trim().is_empty() || text.chars().count() > 2000 {
                    return Err(format!("{ctx}: text= needs 1 to 2000 letters"));
                }
                let font = match kw.get("font").map(|v| v.as_str(ctx)).transpose()? {
                    Some(file) => Some(self.scene.read_asset_bytes(file, MAX_FILE).map_err(|e| format!("{ctx}: {e}"))?.into_owned().into()),
                    None => None,
                };
                let half = above_0("size", num_kw(kw, &["size"], ctx)?.unwrap_or(0.1))? * 0.5;
                let longest = text.lines().map(|l| l.chars().count()).max().unwrap_or(1) as f64;
                layer.name = text.lines().next().unwrap_or_default().to_string();
                (Art::Text { text, font }, Some([half, half, half * longest.max(2.0) * 0.8]))
            };
            let depth = num_kw(kw, &["depth"], ctx)?.map(|d| above_0("depth", d)).transpose()?;
            let places = if let Some(name) = kw.get("anchor").map(|v| v.as_str(ctx)).transpose()? {
                if let Some(key) = ["at", "dir", "up"].into_iter().find(|k| kw.contains_key(*k)) {
                    return Err(format!("{ctx}: {key}= is already given by anchor="));
                }
                let a = mesh.decal_anchors().iter().find(|a| a.name == name);
                let a = a.ok_or_else(|| format!("{ctx}: this part has no decal_anchor '{name}'"))?;
                let [w, h, d] = half.map_or(a.size.map(|s| s * 0.5), |[w, h, _]| [w, h, a.size[2] * 0.5]);
                let (sin, cos) = num_kw(kw, &["rot"], ctx)?.unwrap_or(0.0).to_radians().sin_cos();
                let (right, up) = (a.up.cross(a.normal), a.up);
                let (right, up) = (right * cos + up * sin, up * cos - right * sin);
                let place = Place { center: a.origin, right: right * w, up: up * h, out: a.normal * depth.unwrap_or(d) };
                vec![place]
            } else {
                let half = half.unwrap_or([0.5; 3]);
                let ats = kw.get("at").ok_or_else(|| format!("{ctx}: at=(x, y, z) is missing"))?.as_vec3_list(ctx)?;
                if ats.is_empty() || ats.len() > MAX_BATCH_POINTS {
                    return Err(format!("{ctx}: at= needs 1 to {MAX_BATCH_POINTS} points"));
                }
                let (dir, up) = (vec3("dir", Vec3::Y)?, vec3("up", Vec3::Z)?);
                let rot = num_kw(kw, &["rot"], ctx)?.unwrap_or(0.0);
                let half = [half[0], half[1], depth.unwrap_or(half[2])];
                let places = ats.iter().map(|at| Place::on(mesh, *at, dir, up, rot, half));
                places.collect::<Result<Vec<_>, _>>().map_err(|e| format!("{ctx}: {}", e.trim_start_matches("paint: ")))?
            };
            Mark::Stamp { art, places }
        };
        layer.mark = Some(mark);
        let only = kw.get("mat").map(|v| v.as_str(ctx)).transpose()?;
        mesh.add_mark(&layer, atlas_size(kw, ctx)?, only).map_err(|e| format!("{ctx}: {e}"))
    }

    fn enter(&mut self) -> Result<(), String> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            // A bracket or call enters two parser levels (pipe, then unary), and the
            // statement itself takes the first two.
            return Err(format!(
                "line {}: expression nesting exceeds limit ({MAX_PARSE_DEPTH} parser levels). \
                 Brackets and calls use two levels each, so they can nest about {} deep",
                self.line(),
                MAX_PARSE_DEPTH / 2 - 1
            ));
        }
        Ok(())
    }
    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].0
    }
    fn line(&self) -> usize {
        self.toks[self.pos].1
    }
    fn bump(&mut self) -> Tok {
        let t = self.toks[self.pos].0.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn expect(&mut self, expected: &Tok) -> Result<(), String> {
        if self.peek() == expected {
            self.bump();
            Ok(())
        } else {
            Err(format!(
                "line {}: expected {}, got {}",
                self.line(),
                expected.describe(),
                self.peek().describe()
            ))
        }
    }

    fn run(&mut self, until: Option<std::time::Instant>) -> Result<(), String> {
        while !matches!(self.peek(), Tok::Eof) {
            while matches!(self.peek(), Tok::Newline) {
                self.bump();
            }
            if matches!(self.peek(), Tok::Eof) {
                break;
            }
            self.stmts += 1;
            let max_stmts = self.scene.max_statements;
            if max_stmts > 0 && self.stmts > max_stmts {
                return Err(format!(
                    "script exceeds maximum statement limit ({max_stmts})"
                ));
            }
            if until.is_some_and(|t| std::time::Instant::now() > t) {
                return Err(format!("line {}: {}", self.line(), crate::repair::STOPPED));
            }
            let mark = sculta_core::boolean::tool_nudge_mark();
            self.parse_stmt()?;
            if let Some(mark) = mark {
                self.check_statement_nudges(mark)?;
            }
            if !matches!(self.peek(), Tok::Newline | Tok::Eof) {
                return Err(format!(
                    "line {}: unexpected {} after end of statement (one statement per line, or separate with ';')",
                    self.line(),
                    self.peek().describe()
                ));
            }
            while matches!(self.peek(), Tok::Newline) {
                self.bump();
            }
        }
        if let Some((line, name, sel)) = self.last_stmt_bare_selector.take() {
            let fallback = self.scene.last_part_name().unwrap_or("none").to_string();
            if self.scene.strict_manifold {
                return Err(format!(
                    "line {line}: '{name} = {sel}' evaluates to selector keyword '{sel}', not a part (no part '{name}' was created; export would fall back to '{fallback}')"
                ));
            }
            self.scene.push_warning(format!(
                "line {line}: '{name} = {sel}' evaluates to selector keyword '{sel}', not a part; exporting '{fallback}'"
            ));
        }
        self.warn_name_only_mats();
        // Images of layered materials take seconds, which trying out a fix does not have.
        if until.is_none() {
            for note in self.scene.finish_layers()? {
                self.scene.push_warning(note);
            }
        }
        Ok(())
    }

    /// Only warn when both definitions are used by faces in the final scene.
    /// A part can be replaced or deleted later in the script, and its palette
    /// can retain unused entries after reassignment.
    fn warn_name_only_mats(&mut self) {
        let mut checks = std::mem::take(&mut self.name_only_mats);
        if checks.is_empty() {
            return;
        }
        let mut previous = None;
        for node in self.scene.placed_nodes() {
            // Consecutive instances share their prototype.
            if previous.is_some_and(|mesh| Arc::ptr_eq(mesh, node.mesh)) {
                continue;
            }
            previous = Some(node.mesh);
            let materials = &node.mesh.materials;
            if !materials.iter().any(|m| checks.contains_key(&m.name)) {
                continue;
            }
            let mut used = vec![false; materials.len()];
            for face in &node.mesh.faces {
                if let Some(slot) = used.get_mut(face.mat_id as usize) {
                    *slot = true;
                }
            }
            for (mat, active) in materials.iter().zip(used) {
                if !active {
                    continue;
                }
                let Some(check) = checks.get_mut(&mat.name) else {
                    continue;
                };
                if *mat == check.material {
                    check.used = true;
                } else if check.other_owner.is_none() {
                    check.other_owner = Some(node.name.to_owned());
                }
            }
        }
        let mut conflicts: Vec<_> = checks
            .into_iter()
            .filter_map(|(name, check)| {
                check
                    .other_owner
                    .filter(|_| check.used)
                    .map(|owner| (check.line, name, owner))
            })
            .collect();
        conflicts.sort_unstable();
        for (line, name, owner) in conflicts {
            self.scene.push_warning(format!(
                "line {line}: mat(\"{name}\") with only a name creates a default material. To reuse the material on {owner}, repeat its arguments."
            ));
        }
    }

    /// A strict script fails at the statement whose Boolean needed a shifted tool, naming the
    /// part it assigns and its line, instead of at the end of the script as 'scene'.
    fn check_statement_nudges(&mut self, mark: usize) -> Result<(), String> {
        if !self.scene.strict_manifold {
            return Ok(());
        }
        let events = sculta_core::boolean::tool_nudges_since(mark);
        if !events.iter().any(|e| e.kind.perturbs_result()) {
            return Ok(());
        }
        let target = self.current_target.clone().unwrap_or_else(|| "result".to_string());
        let reason = sculta_core::boolean::tool_nudge_warning(&events).unwrap_or_default();
        let typed = crate::LangError::InvariantViolation {
            context: format!("line {}: '{target}'", self.stmt_line),
            part: target,
            reason,
        };
        let msg = typed.to_string();
        self.invariant_err = Some(typed);
        Err(msg)
    }

    fn map_scene_err(&mut self, ctx: &str, err: sculta_core::SceneError) -> String {
        let typed = crate::LangError::from_scene(ctx, err);
        let msg = typed.to_string();
        if typed.is_invariant_violation() {
            self.invariant_err = Some(typed);
        }
        msg
    }

    fn parse_stmt(&mut self) -> Result<(), String> {
        let stmt_line = self.line();
        self.stmt_line = stmt_line;
        self.last_stmt_bare_selector = None;
        self.current_target = None;
        self.pending_group = None;
        self.consumed_reads.clear();
        self.refined_reads.clear();
        // Check `def name(p1, p2=default) = expr`
        if matches!(self.peek(), Tok::Ident(s) if s == "def")
            && !matches!(self.toks.get(self.pos + 1).map(|t| &t.0), Some(Tok::Eq))
        {
            return self.parse_def_stmt();
        }
        if matches!(
            self.toks.get(self.pos..self.pos + 3),
            Some([(Tok::Ident(f), _), (Tok::Ident(_), _), (Tok::Ident(inkw), _)])
                if f == "for" && inkw == "in"
        ) {
            return Err(pipe_expr::statement_for_error(stmt_line));
        }
        // Check `ID = expr`
        if let Tok::Ident(name) = self.peek().clone() {
            if self.pos + 1 < self.toks.len() && matches!(self.toks[self.pos + 1].0, Tok::Eq) {
                if is_reserved_constant(&name) {
                    return Err(format!(
                        "line {stmt_line}: cannot assign to built-in constant '{name}'"
                    ));
                }
                self.bump(); // ident
                self.bump(); // '='
                self.current_target = Some(name.clone());
                let rhs_start = self.pos;
                let (val, val_certs) = self.parse_pipe_certified()?;
                let rhs_end = self.pos;
                if rhs_end == rhs_start + 1 {
                    if let Tok::Ident(ref rhs_id) = self.toks[rhs_start].0 {
                        if is_bare_selector_kw(rhs_id) && matches!(&val, Val::Str(s) | Val::BareAxis(s) if s == rhs_id)
                        {
                            self.last_stmt_bare_selector =
                                Some((stmt_line, name.clone(), rhs_id.clone()));
                        }
                    }
                }
                let stored_val = match val {
                    Val::Mesh(mut m) => {
                        if !name.starts_with('_') {
                            let ctx = format!("line {stmt_line}");
                            self.scene
                                .set_part_certified(name.clone(), Arc::unwrap_or_clone(m), val_certs)
                                .map_err(|e| self.map_scene_err(&ctx, e))?;
                            if let Some((grp, pivot)) = self.pending_group.take() {
                                self.scene
                                    .set_part_group(&name, &grp)
                                    .map_err(|e| self.map_scene_err(&ctx, e))?;
                                if let Some(pivot) = pivot {
                                    self.scene
                                        .set_group_pivot(&grp, pivot)
                                        .map_err(|e| self.map_scene_err(&ctx, e))?;
                                }
                            }
                            crate::bare_expr::mark_provenance(
                                self.scene,
                                &name,
                                std::mem::take(&mut self.consumed_reads),
                                std::mem::take(&mut self.refined_reads),
                            );
                            // Keep Parser::vars synced with the winding-corrected mesh stored in Scene.
                            Val::Mesh(Arc::clone(
                                self.scene
                                    .get_part(&name)
                                    .map_err(|e| format!("line {stmt_line}: {e}"))?,
                            ))
                        } else {
                            if let Some((si, mf)) = val_certs {
                                if let Some(inner) = Arc::get_mut(&mut m) {
                                    inner.add_certificates(si, mf);
                                }
                            }
                            Val::Mesh(m)
                        }
                    }
                    Val::Num(n) => {
                        if !name.starts_with('_') && n.is_finite() {
                            self.scene.set_scalar(name.clone(), n);
                        }
                        Val::Num(n)
                    }
                    other => other,
                };
                // Only numbers persist across evals: drop the number this name held before.
                if !matches!(stored_val, Val::Num(_)) {
                    self.scene.remove_scalar(&name);
                }
                self.vars.insert(name, stored_val);
                return Ok(());
            }
        }
        let expr_start = self.pos;
        let (val, val_certs) = self.parse_pipe_certified()?;
        match val {
            // A single standalone mesh in an empty scene is the implicit result.
            Val::Mesh(m) if self.scene.last_part_name().is_none() => {
                let ctx = format!("line {stmt_line}");
                self.scene
                    .set_part_certified("result", Arc::unwrap_or_clone(m), val_certs)
                    .map_err(|e| self.map_scene_err(&ctx, e))?;
                crate::bare_expr::mark_provenance(
                    self.scene,
                    "result",
                    std::mem::take(&mut self.consumed_reads),
                    std::mem::take(&mut self.refined_reads),
                );
            }
            Val::Mesh(_) => {
                let head = match &self.toks[expr_start..self.pos] {
                    // Reading an existing part does not create geometry.
                    [(Tok::Ident(id), _)] if self.scene.get_part(id).is_ok() => return Ok(()),
                    [(Tok::Ident(id), _), (Tok::Pipe, _), (Tok::Ident(op), _), rest @ ..]
                        if !id.starts_with('_') =>
                    {
                        let chained = rest.iter().any(|(t, _)| matches!(t, Tok::Pipe));
                        Some((id.as_str(), op.as_str(), chained))
                    }
                    _ => None,
                };
                return Err(crate::bare_expr::discarded_expr_error(stmt_line, head));
            }
            Val::List(items) if items.iter().any(Val::contains_mesh) => {
                return Err(format!(
                    "line {stmt_line}: standalone mesh list would be discarded. Assign it to a variable or combine it with 'part = union([...])'."
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn parse_def_stmt(&mut self) -> Result<(), String> {
        let def_line = self.line();
        self.bump(); // 'def'
        let macro_name = match self.bump() {
            Tok::Ident(s) => s,
            other => {
                return Err(format!(
                    "line {def_line}: expected macro name after 'def', got {}",
                    other.describe()
                ))
            }
        };
        if is_core_name(&macro_name) {
            return Err(format!(
                "line {def_line}: cannot redefine built-in '{macro_name}'"
            ));
        }
        self.expect(&Tok::LParen)?;
        let mut params: Vec<MacroParam> = Vec::new();
        let mut seen_default = false;
        while !matches!(self.peek(), Tok::RParen | Tok::Eof) {
            let p_line = self.line();
            let pname = match self.bump() {
                Tok::Ident(s) => s,
                other => {
                    return Err(format!(
                        "line {p_line}: expected parameter name in macro '{macro_name}', got {}",
                        other.describe()
                    ))
                }
            };
            if params.iter().any(|p| p.name == pname) {
                return Err(format!(
                    "line {p_line}: duplicate parameter '{pname}' in macro '{macro_name}'"
                ));
            }
            let default_range = if matches!(self.peek(), Tok::Eq) {
                self.bump(); // '='
                let d_start = self.pos;
                let mut p_depth = 0usize;
                let mut b_depth = 0usize;
                while !matches!(self.peek(), Tok::Eof) {
                    if p_depth == 0
                        && b_depth == 0
                        && matches!(self.peek(), Tok::Comma | Tok::RParen)
                    {
                        break;
                    }
                    match self.peek() {
                        Tok::LParen => p_depth += 1,
                        Tok::RParen => p_depth = p_depth.saturating_sub(1),
                        Tok::LBracket => b_depth += 1,
                        Tok::RBracket => b_depth = b_depth.saturating_sub(1),
                        _ => {}
                    }
                    self.bump();
                }
                let d_end = self.pos;
                if d_start == d_end {
                    return Err(format!(
                        "line {p_line}: missing default expression for parameter '{pname}' in macro '{macro_name}'"
                    ));
                }
                seen_default = true;
                Some((d_start, d_end))
            } else {
                if seen_default {
                    return Err(format!(
                        "line {p_line}: non-default parameter '{pname}' follows default parameter in macro '{macro_name}'"
                    ));
                }
                None
            };
            params.push(MacroParam {
                name: pname,
                default_range,
            });
            if matches!(self.peek(), Tok::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        self.expect(&Tok::Eq)?;
        let body_start = self.pos;
        let mut p_depth = 0usize;
        let mut b_depth = 0usize;
        while !matches!(self.peek(), Tok::Newline | Tok::Eof) {
            match self.peek() {
                Tok::LParen => p_depth += 1,
                Tok::RParen => {
                    if p_depth == 0 {
                        return Err(format!(
                            "line {}: unmatched ')' in macro '{macro_name}'",
                            self.line()
                        ));
                    }
                    p_depth -= 1;
                }
                Tok::LBracket => b_depth += 1,
                Tok::RBracket => {
                    if b_depth == 0 {
                        return Err(format!(
                            "line {}: unmatched ']' in macro '{macro_name}'",
                            self.line()
                        ));
                    }
                    b_depth -= 1;
                }
                _ => {}
            }
            self.bump();
        }
        if p_depth != 0 || b_depth != 0 {
            return Err(format!(
                "line {def_line}: unclosed delimiter in macro '{macro_name}'"
            ));
        }
        let body_end = self.pos;
        if body_start == body_end {
            return Err(format!(
                "line {def_line}: macro '{macro_name}' requires a body expression after '='"
            ));
        }
        let call = CALL_NAMES.contains(&macro_name.as_str());
        if call || PIPE_OP_NAMES.contains(&macro_name.as_str()) {
            let what = if call {
                format!("replaces the built-in {macro_name}() in this script")
            } else {
                format!("takes the call {macro_name}(); '| {macro_name}()' is still the built-in")
            };
            self.scene
                .push_warning(format!("line {def_line}: def {macro_name}() {what}"));
        }
        self.macros.insert(
            macro_name,
            MacroDef {
                params,
                body_start,
                body_end,
            },
        );
        Ok(())
    }

    fn parse_pipe(&mut self) -> Result<Val, String> {
        let (mut val, certs) = self.parse_pipe_certified()?;
        if let (Val::Mesh(ref mut m), Some((si, mf))) = (&mut val, certs) {
            if let Some(inner) = Arc::get_mut(m) {
                inner.add_certificates(si, mf);
            }
        }
        Ok(val)
    }

    fn parse_pipe_certified(&mut self) -> Result<(Val, Option<(bool, bool)>), String> {
        self.enter()?;
        let res = (|| {
            let head_start = self.pos;
            let mut cur = self.parse_add()?;
            let head_ident = if self.pos == head_start + 1 {
                if let Tok::Ident(ref id) = self.toks[head_start].0 {
                    Some(id.clone())
                } else {
                    None
                }
            } else {
                None
            };
            let mut used_bool_op = false;
            let mut used_refine_op = false;
            let mut pipe_certs: Option<(bool, bool)> = None;
            let mut first_pipe = true;
            while matches!(self.peek(), Tok::Pipe) {
                self.bump();
                let line = self.line();
                let op_name = match self.bump() {
                    Tok::Ident(s) => s,
                    other => {
                        return Err(format!(
                            "line {line}: expected op name after '|', got {}",
                            other.describe()
                        ))
                    }
                };
                let is_bool = is_boolean_op(&op_name);
                if is_inplace_refinement_op(&op_name) {
                    used_refine_op = true;
                }
                if is_bool {
                    self.bool_read_depth += 1;
                }
                let args_res = self.parse_call_args();
                if is_bool {
                    self.bool_read_depth = self.bool_read_depth.saturating_sub(1);
                    used_bool_op = true;
                }
                let (pos_args, kw_args) = args_res?;
                let was_list = matches!(cur, Val::List(_));
                let base = self.mesh_or_union(cur, &format!("line {line}: pipe into '{op_name}'"))?;
                if was_list
                    && pos_args.is_empty()
                    && kw_args.is_empty()
                    && matches!(op_name.as_str(), "add" | "union")
                {
                    first_pipe = false;
                    pipe_certs = None;
                    cur = Val::Mesh(base);
                    continue;
                }
                let in_certs = if first_pipe {
                    head_ident
                        .as_deref()
                        .and_then(|id| self.scene.part_certificates_for_arc(id, &base))
                } else {
                    pipe_certs
                };
                first_pipe = false;
                let (next_mesh, next_certs) =
                    self.apply_pipe_op_certified(base, in_certs, &op_name, pos_args, kw_args, line)?;
                pipe_certs = next_certs;
                cur = Val::Mesh(Arc::new(next_mesh));
            }
            if let Some(id) = head_ident {
                if self.scene.get_part(&id).is_ok() {
                    if used_bool_op {
                        self.consumed_reads.push(id);
                    } else if used_refine_op {
                        self.refined_reads.push(id);
                    }
                }
            }
            Ok((cur, pipe_certs))
        })();
        self.leave();
        res
    }

    fn parse_add(&mut self) -> Result<Val, String> {
        let mut lhs = self.parse_mul()?;
        while matches!(self.peek(), Tok::Plus | Tok::Minus) {
            let line = self.line();
            let op = self.bump();
            let rhs = self.parse_mul()?;
            let ctx = format!("line {line}: arithmetic");
            // `"book_" + n` joins strings (and numbers) so a palette macro can
            // mint a distinct material name per colour (#445). `-` never joins.
            if op == Tok::Plus && (matches!(lhs, Val::Str(_)) || matches!(rhs, Val::Str(_))) {
                let mut text = lhs.into_concat_text(&ctx)?;
                let suffix = rhs.into_concat_text(&ctx)?;
                self.join_bytes_left = self.join_bytes_left
                    .checked_sub(text.len().saturating_add(suffix.len()))
                    .ok_or_else(|| format!("{ctx}: string joins exceed {MAX_JOIN_BYTES} bytes per evaluation"))?;
                text.push_str(&suffix);
                lhs = Val::Str(text);
                continue;
            }
            lhs = match (op, lhs, rhs) {
                (Tok::Plus, Val::List(xs), Val::List(ys)) => {
                    let meshes = xs.iter().chain(&ys).any(Val::contains_mesh);
                    let max = if meshes { MAX_BATCH_POINTS } else { self.scene.max_list_items };
                    Val::List(pipe_expr::concat_lists(xs, ys, max, &ctx)?)
                }
                (Tok::Plus, Val::List(_), _) | (Tok::Plus, _, Val::List(_)) => {
                    return Err(format!("{ctx}: '+' requires two numbers or two lists"));
                }
                (op, l, r) => {
                    let a = l.as_num(&ctx)?;
                    let b = r.as_num(&ctx)?;
                    let v = if op == Tok::Plus { a + b } else { a - b };
                    Val::Num(check_finite(v, &ctx)?)
                }
            };
        }
        Ok(lhs)
    }

    fn parse_mul(&mut self) -> Result<Val, String> {
        let mut lhs = self.parse_unary()?;
        while matches!(
            self.peek(),
            Tok::Star | Tok::Slash | Tok::SlashSlash | Tok::Percent
        ) {
            let line = self.line();
            let op = self.bump();
            let rhs = self.parse_unary()?;
            let ctx = format!("line {line}: arithmetic");
            let a = lhs.as_num(&ctx)?;
            let b = rhs.as_num(&ctx)?;
            let r = match op {
                Tok::Star => a * b,
                Tok::Slash => a / b,
                Tok::SlashSlash => {
                    pipe_expr::floored_div(a, b).ok_or_else(|| format!("{ctx}: '//' by zero"))?
                }
                _ => pipe_expr::floored_rem(a, b).ok_or_else(|| format!("{ctx}: '%' by zero"))?,
            };
            lhs = Val::Num(check_finite(r, &ctx)?);
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Val, String> {
        self.enter()?;
        let res = if matches!(self.peek(), Tok::Minus) {
            let line = self.line();
            self.bump();
            let v = self.parse_unary()?;
            match v {
                Val::Str(ref s) | Val::BareAxis(ref s) if matches!(s.as_str(), "x" | "y" | "z") => {
                    Ok(Val::Str(format!("-{s}")))
                }
                other => Ok(Val::Num(-other.as_num(&format!("line {line}: unary '-'"))?)),
            }
        } else if matches!(self.peek(), Tok::Plus) {
            self.bump();
            self.parse_unary()
        } else {
            self.parse_atom()
        };
        self.leave();
        res
    }

    fn parse_atom(&mut self) -> Result<Val, String> {
        let line = self.line();
        match self.bump() {
            Tok::Num(n) => Ok(Val::Num(n)),
            Tok::Str(s) => Ok(Val::Str(s)),
            Tok::LParen => {
                if matches!(self.peek(), Tok::RParen) {
                    self.bump();
                    return Ok(Val::List(Vec::new()));
                }
                let first = self.parse_pipe()?;
                if matches!(self.peek(), Tok::Comma) {
                    let mut items = vec![first];
                    while matches!(self.peek(), Tok::Comma) {
                        self.bump();
                        if matches!(self.peek(), Tok::RParen) {
                            break;
                        }
                        items.push(self.parse_pipe()?);
                    }
                    self.expect(&Tok::RParen)?;
                    Ok(Val::List(items))
                } else {
                    self.expect(&Tok::RParen)?;
                    Ok(first)
                }
            }
            Tok::LBracket => {
                if let Some(for_pos) = self.find_list_comp_for() {
                    return self.parse_list_comp(self.pos, for_pos, line);
                }
                let mut items = Vec::new();
                while !matches!(self.peek(), Tok::RBracket | Tok::Eof) {
                    items.push(self.parse_pipe()?);
                    if matches!(self.peek(), Tok::Comma) {
                        self.bump();
                    } else {
                        break;
                    }
                }
                self.expect(&Tok::RBracket)?;
                Ok(Val::List(items))
            }
            Tok::Ident(id) => {
                if matches!(self.peek(), Tok::LParen) {
                    let is_bool = is_boolean_op(&id);
                    if is_bool {
                        self.bool_read_depth += 1;
                    }
                    let args_res = self.parse_call_args_named();
                    if is_bool {
                        self.bool_read_depth = self.bool_read_depth.saturating_sub(1);
                    }
                    let (pos_args, kw_args, arg_names) = args_res?;
                    if is_inplace_refinement_op(&id) && !self.macros.contains_key(&id) {
                        if let Some(Some(src_name)) = arg_names.pos.first() {
                            if self.scene.get_part(src_name).is_ok() {
                                self.refined_reads.push(src_name.clone());
                            }
                        }
                    }
                    return self.eval_call(&id, pos_args, kw_args, &arg_names, line);
                }
                match id.as_str() {
                    "true" | "True" => Ok(Val::Bool(true)),
                    "false" | "False" => Ok(Val::Bool(false)),
                    "pi" | "PI" => Ok(Val::Num(PI)),
                    _ => {
                        if let Some(v) = self.vars.get(&id) {
                            if self.bool_read_depth > 0 && self.scene.get_part(&id).is_ok() {
                                self.consumed_reads.push(id.clone());
                            }
                            self.copy_values_left = self.copy_values_left.checked_sub(v.copy_cost()).ok_or_else(|| {
                                format!("line {line}: '{id}' was copied too often: variables are limited to {MAX_COPIED_VALUES} values read per evaluation")
                            })?;
                            Ok(v.clone())
                        } else if let Ok(m) = self.scene.get_part(&id) {
                            if self.bool_read_depth > 0 {
                                self.consumed_reads.push(id.clone());
                            }
                            Ok(Val::Mesh(Arc::clone(m)))
                        } else if matches!(id.as_str(), "x" | "y" | "z") {
                            Ok(Val::BareAxis(id))
                        } else if is_bare_selector_kw(id.as_str()) {
                            Ok(Val::Str(id))
                        } else {
                            let mut candidates: Vec<String> = self.vars.keys().cloned().collect();
                            for p in self.scene.part_names() {
                                if !self.vars.contains_key(&p) {
                                    candidates.push(p);
                                }
                            }
                            let lower = id.to_lowercase();
                            let best = candidates
                                .iter()
                                .map(|k| (edit_distance(&lower, &k.to_lowercase()), k.as_str()))
                                .min();
                            let hint = match best {
                                Some((d, k)) if d <= 2.max(id.len() / 3) => format!(" (did you mean '{k}'?)"),
                                _ if id.starts_with('_') => {
                                    " (`_`-prefixed names are local to a single eval and are not saved to the scene)"
                                        .into()
                                }
                                _ => String::new(),
                            };
                            Err(format!("line {line}: unknown identifier '{id}'{hint}"))
                        }
                    }
                }
            }
            other => Err(format!("line {line}: unexpected {}", other.describe())),
        }
    }

    /// Look ahead from just after `[` for a top-level `for` keyword before any depth-0 `,` or `]`.
    fn find_list_comp_for(&self) -> Option<usize> {
        let mut k = self.pos;
        let mut p_depth = 0usize;
        let mut b_depth = 0usize;
        while k < self.toks.len() {
            match &self.toks[k].0 {
                Tok::Eof => return None,
                Tok::LParen => p_depth += 1,
                Tok::RParen => p_depth = p_depth.saturating_sub(1),
                Tok::LBracket => b_depth += 1,
                Tok::RBracket => {
                    if b_depth == 0 && p_depth == 0 {
                        return None;
                    }
                    b_depth = b_depth.saturating_sub(1);
                }
                Tok::Comma if p_depth == 0 && b_depth == 0 => return None,
                Tok::Ident(s) if p_depth == 0 && b_depth == 0 && s == "for" => return Some(k),
                _ => {}
            }
            k += 1;
        }
        None
    }

    fn parse_list_comp(
        &mut self,
        body_start: usize,
        for_pos: usize,
        line: usize,
    ) -> Result<Val, String> {
        let ctx = format!("line {line}: list comprehension");
        if body_start == for_pos {
            return Err(format!("{ctx}: missing expression before 'for'"));
        }
        self.parse_comp_clause(body_start, for_pos, for_pos, line)
    }

    /// The position just past the `]` that closes the comprehension being parsed.
    fn comp_end(&self, ctx: &str) -> Result<usize, String> {
        let mut depth = 0usize;
        for (k, (tok, _)) in self.toks.iter().enumerate().skip(self.pos) {
            match tok {
                Tok::LParen | Tok::LBracket => depth += 1,
                Tok::RBracket if depth == 0 => return Ok(k + 1),
                Tok::RParen | Tok::RBracket => depth = depth.saturating_sub(1),
                _ => {}
            }
        }
        Err(format!("{ctx}: missing ']'"))
    }

    /// One `for targets in items` clause at `for_pos`; the body is `body_start..body_end`.
    fn parse_comp_clause(
        &mut self,
        body_start: usize,
        body_end: usize,
        for_pos: usize,
        line: usize,
    ) -> Result<Val, String> {
        let ctx = format!("line {line}: list comprehension");
        self.pos = for_pos + 1; // past 'for'
        let (var_names, unpack) = self.parse_comp_targets(&ctx)?;
        match self.bump() {
            Tok::Ident(ref s) if s == "in" => {}
            other => {
                return Err(format!(
                    "{ctx}: expected 'in' after '{}', got {}",
                    var_names.join(", "),
                    other.describe()
                ))
            }
        }
        let items = if matches!(self.peek(), Tok::Ident(s) if s == "range")
            && matches!(self.toks.get(self.pos + 1).map(|t| &t.0), Some(Tok::LParen))
        {
            self.bump(); // "range"
            let (r_pos, r_kw) = self.parse_call_args()?;
            pipe_expr::expand_range(r_pos, r_kw, self.scene.max_list_items, &ctx)?
        } else {
            let iter_val = self.parse_pipe()?;
            pipe_expr::expect_comp_list(iter_val, self.scene.max_list_items, &ctx)?
        };
        let max_results = self.scene.max_list_items;
        let max_steps = max_results.saturating_mul(4).max(MAX_TOTAL_COMP_STEPS);
        let next_for = matches!(self.peek(), Tok::Ident(s) if s == "for").then_some(self.pos);
        let after_bracket = match next_for {
            Some(_) => self.comp_end(&ctx)?,
            None => {
                self.expect(&Tok::RBracket)?;
                self.pos
            }
        };

        // Moved out, not cloned: a long list under a loop variable's name is not copied per clause.
        let locals_mark = self.locals.len();
        for n in &var_names {
            let prev = self.vars.remove(n);
            self.locals.push((n.clone(), prev));
        }
        let item_count = items.len();
        let eval_res: Result<Vec<Val>, String> = (|| {
            let mut out = Vec::with_capacity(items.len());
            let mut meshes = 0usize;
            // Checked as results arrive, so a long comprehension of solids fails early.
            let mut count_meshes = |values: &[Val]| {
                meshes += values.iter().map(Val::mesh_count).sum::<usize>();
                if meshes > MAX_BATCH_POINTS {
                    return Err(mesh_limit(&ctx));
                }
                Ok(())
            };
            for (idx, item) in items.into_iter().enumerate() {
                self.comp_steps += 1;
                if self.comp_steps > max_steps {
                    return Err(format!(
                        "{ctx}: total list comprehension iterations exceed limit ({max_steps})"
                    ));
                }
                if !unpack {
                    self.vars.insert(var_names[0].clone(), item);
                } else {
                    let values = pipe_expr::unpack_comp_item(item, var_names.len(), idx, item_count, &ctx)?;
                    for (name, v) in var_names.iter().zip(values) {
                        self.vars.insert(name.clone(), v);
                    }
                }
                if let Some(inner) = next_for {
                    // A later clause sees this one's variables; its results join one flat list.
                    // Each clause recurses, so it counts against the nesting limit like a bracket.
                    let clause = self
                        .enter()
                        .and_then(|()| self.parse_comp_clause(body_start, body_end, inner, line));
                    self.leave();
                    let Val::List(values) = clause? else {
                        unreachable!("a clause returns a list");
                    };
                    count_meshes(&values)?;
                    out.extend(values);
                    if out.len() > max_results {
                        return Err(format!("{ctx}: more than {max_results} results"));
                    }
                    continue;
                }
                self.pos = body_start;
                let item_val = self.parse_pipe()?;
                if self.pos != body_end {
                    return Err(format!(
                        "line {}: unexpected {} before 'for' in list comprehension",
                        self.line(),
                        self.peek().describe()
                    ));
                }
                // Every step of this clause makes as many, so the first one tells: no need
                // to build hundreds of solids before refusing.
                if idx == 0 && item_val.mesh_count().saturating_mul(item_count) > MAX_BATCH_POINTS {
                    return Err(mesh_limit(&ctx));
                }
                count_meshes(std::slice::from_ref(&item_val))?;
                out.push(item_val);
            }
            Ok(out)
        })();

        self.unbind_locals(locals_mark);
        self.pos = after_bracket;
        Ok(Val::List(eval_res?))
    }

    /// Loop targets after `for`: `x`, `x, z`, `(x, z)`, `(x, z,)` or `(x,)`.
    /// Returns the target names and whether elements must be unpacked (true when
    /// a comma was present, so `(x)` binds whole elements while `(x,)` unpacks 1-tuples).
    fn parse_comp_targets(&mut self, ctx: &str) -> Result<(Vec<String>, bool), String> {
        let parenthesized = matches!(self.peek(), Tok::LParen);
        if parenthesized {
            self.bump();
        }
        let mut names: Vec<String> = Vec::new();
        let mut saw_comma = false;
        loop {
            let after = match (names.is_empty(), parenthesized) {
                (true, false) => "'for'",
                (true, true) => "'('",
                (false, _) => "','",
            };
            let name = match self.bump() {
                Tok::Ident(s) if !matches!(s.as_str(), "for" | "in" | "def") => s,
                other => {
                    return Err(format!(
                        "{ctx}: expected loop variable name after {after}, got {}",
                        other.describe()
                    ))
                }
            };
            if names.contains(&name) {
                return Err(format!("{ctx}: loop variable '{name}' is named twice"));
            }
            names.push(name);
            if matches!(self.peek(), Tok::Comma) {
                self.bump();
                saw_comma = true;
                if parenthesized && matches!(self.peek(), Tok::RParen) {
                    break;
                }
            } else {
                break;
            }
        }
        if parenthesized {
            self.expect(&Tok::RParen)?;
        }
        Ok((names, saw_comma))
    }

    /// Exchange a local's value in `vars` with the one it covers.
    fn swap_local(vars: &mut HashMap<String, Val>, (name, covered): &mut (String, Option<Val>)) {
        let current = vars.remove(name);
        if let Some(v) = std::mem::replace(covered, current) {
            vars.insert(name.clone(), v);
        }
    }

    /// Drop every local bound since `mark` and bring back the values they covered.
    fn unbind_locals(&mut self, mark: usize) {
        for mut local in self.locals.drain(mark..).rev() {
            Self::swap_local(&mut self.vars, &mut local);
        }
    }

    fn eval_macro_call(
        &mut self,
        name: &str,
        mdef: MacroDef,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        line: usize,
    ) -> Result<Val, String> {
        let ctx = format!("line {line}: {name}()");
        if self.macro_depth >= MAX_MACRO_DEPTH {
            return Err(format!(
                "{ctx}: macro call depth exceeds limit ({MAX_MACRO_DEPTH})"
            ));
        }
        self.macro_calls += 1;
        let max_calls = self.scene.max_macro_calls;
        if max_calls > 0 && self.macro_calls > max_calls {
            return Err(format!(
                "{ctx}: total macro calls exceed limit ({max_calls})"
            ));
        }
        if pos.len() > mdef.params.len() {
            return Err(format!(
                "{ctx}: takes at most {} positional argument(s), got {}",
                mdef.params.len(),
                pos.len()
            ));
        }
        let param_names: Vec<&str> = mdef.params.iter().map(|p| p.name.as_str()).collect();
        check_allowed_kwargs(&kw, &param_names, &ctx)?;
        for (i, p) in mdef.params.iter().enumerate() {
            if i < pos.len() && kw.contains_key(&p.name) {
                return Err(format!(
                    "{ctx}: parameter '{}' passed both positionally and by keyword",
                    p.name
                ));
            }
        }

        let saved_pos = self.pos;
        self.macro_depth += 1;
        // The body sees the script's variables, not its caller's parameters or loop variables.
        let mut callers = std::mem::take(&mut self.locals);
        for local in callers.iter_mut().rev() {
            Self::swap_local(&mut self.vars, local);
        }

        let result: Result<Val, String> = (|| {
            for (i, param) in mdef.params.iter().enumerate() {
                let val = if i < pos.len() {
                    pos[i].clone()
                } else if let Some(v) = kw.get(&param.name) {
                    v.clone()
                } else if let Some((d_start, d_end)) = param.default_range {
                    self.pos = d_start;
                    let v = self.parse_pipe()?;
                    if self.pos != d_end {
                        return Err(format!(
                            "line {}: unexpected {} in default value for parameter '{}'",
                            self.line(),
                            self.peek().describe(),
                            param.name
                        ));
                    }
                    v
                } else {
                    return Err(format!("{ctx}: missing required argument '{}'", param.name));
                };
                let old = self.vars.insert(param.name.clone(), val);
                self.locals.push((param.name.clone(), old));
            }
            self.pos = mdef.body_start;
            let val = self.parse_pipe()?;
            if self.pos != mdef.body_end {
                return Err(format!(
                    "line {}: unexpected {} in body of macro '{name}'",
                    self.line(),
                    self.peek().describe()
                ));
            }
            Ok(val)
        })();

        self.unbind_locals(0);
        for local in &mut callers {
            Self::swap_local(&mut self.vars, local);
        }
        self.locals = callers;
        self.pos = saved_pos;
        self.macro_depth = self.macro_depth.saturating_sub(1);
        result
    }

    fn parse_call_args(&mut self) -> Result<(Vec<Val>, HashMap<String, Val>), String> {
        let (pos, kw, _) = self.parse_call_args_named()?;
        Ok((pos, kw))
    }

    fn parse_call_args_named(&mut self) -> Result<ParsedCallArgs, String> {
        self.expect(&Tok::LParen)?;
        let mut pos_args = Vec::new();
        let mut kw_args = HashMap::new();
        let mut names = ArgNames::default();
        while !matches!(self.peek(), Tok::RParen | Tok::Eof) {
            if let Tok::Ident(k) = self.peek().clone() {
                if self.pos + 1 < self.toks.len() && matches!(self.toks[self.pos + 1].0, Tok::Eq) {
                    if kw_args.contains_key(&k) {
                        return Err(format!(
                            "line {}: duplicate keyword argument '{k}'",
                            self.line()
                        ));
                    }
                    self.bump();
                    self.bump();
                    let arg_start = self.pos;
                    let v = self.parse_pipe()?;
                    if self.pos == arg_start + 1 {
                        if let Tok::Ident(ref id) = self.toks[arg_start].0 {
                            names.kw.insert(k.clone(), id.clone());
                        }
                    }
                    kw_args.insert(k, v);
                } else {
                    let arg_start = self.pos;
                    let v = self.parse_pipe()?;
                    let arg_name = if self.pos == arg_start + 1 {
                        if let Tok::Ident(ref id) = self.toks[arg_start].0 {
                            Some(id.clone())
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    pos_args.push(v);
                    names.pos.push(arg_name);
                }
            } else {
                let arg_start = self.pos;
                let v = self.parse_pipe()?;
                let arg_name = if self.pos == arg_start + 1 {
                    if let Tok::Ident(ref id) = self.toks[arg_start].0 {
                        Some(id.clone())
                    } else {
                        None
                    }
                } else {
                    None
                };
                pos_args.push(v);
                names.pos.push(arg_name);
            }
            if matches!(self.peek(), Tok::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        self.expect(&Tok::RParen)?;
        Ok((pos_args, kw_args, names))
    }

    fn eval_call(
        &mut self,
        name: &str,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        arg_names: &ArgNames,
        line: usize,
    ) -> Result<Val, String> {
        self.eval_call_inner(name, pos, kw, arg_names, line)
            .map_err(|err| attach_topic_usage_hint(name, err))
    }

    fn eval_call_inner(
        &mut self,
        name: &str,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        arg_names: &ArgNames,
        line: usize,
    ) -> Result<Val, String> {
        if let Some(mdef) = self.macros.get(name).cloned() {
            return self.eval_macro_call(name, mdef, pos, kw, line);
        }
        let ctx = format!("line {line}: {name}()");
        if let Some(allowed) = allowed_call_kwargs(name) {
            check_allowed_kwargs(&kw, allowed, &ctx)?;
        }
        check_positional_count(
            pos.len(),
            max_call_positional(name),
            allowed_call_kwargs(name),
            &ctx,
        )?;
        let get_num_any = |idx: usize, keys: &[&str], def: Option<f64>| -> Result<f64, String> {
            for &k in keys {
                if let Some(v) = kw.get(k) {
                    return v.as_num(&ctx);
                }
            }
            if idx < pos.len() {
                pos[idx].as_num(&ctx)
            } else if let Some(d) = def {
                Ok(d)
            } else {
                Err(format!("{ctx}: missing argument '{}' (pos {idx})", keys[0]))
            }
        };
        let get_num = |idx: usize, key: &str, def: Option<f64>| -> Result<f64, String> {
            get_num_any(idx, &[key], def)
        };

        // Math helpers & spatial inspection queries
        match name {
            "sqrt" => {
                return Ok(Val::Num(check_finite(
                    get_num(0, "x", None)?.sqrt(),
                    "sqrt",
                )?))
            }
            "sin" => return Ok(Val::Num(check_finite(get_num(0, "x", None)?.sin(), "sin")?)),
            "cos" => return Ok(Val::Num(check_finite(get_num(0, "x", None)?.cos(), "cos")?)),
            "tan" => return Ok(Val::Num(check_finite(get_num(0, "x", None)?.tan(), "tan")?)),
            "asin" => {
                return Ok(Val::Num(check_finite(
                    get_num(0, "x", None)?.asin(),
                    "asin",
                )?))
            }
            "acos" => {
                return Ok(Val::Num(check_finite(
                    get_num(0, "x", None)?.acos(),
                    "acos",
                )?))
            }
            "atan" => {
                return Ok(Val::Num(check_finite(
                    get_num(0, "x", None)?.atan(),
                    "atan",
                )?))
            }
            "atan2" => {
                let y = get_num(0, "y", None)?;
                let x = get_num(1, "x", None)?;
                return Ok(Val::Num(check_finite(y.atan2(x), "atan2")?));
            }
            "abs" => return Ok(Val::Num(get_num(0, "x", None)?.abs())),
            "deg" => {
                return Ok(Val::Num(check_finite(
                    get_num(0, "x", None)?.to_degrees(),
                    "deg",
                )?))
            }
            "rad" => return Ok(Val::Num(get_num(0, "x", None)?.to_radians())),
            "floor" | "ceil" | "round" => {
                let x = get_num(0, "x", None)?;
                let r = match name {
                    "floor" => x.floor(),
                    "ceil" => x.ceil(),
                    _ => x.round(),
                };
                return finite_result(r, &ctx);
            }
            "min" | "max" => {
                if pos.len() < 2 {
                    return Err(format!(
                        "{ctx}: takes at least 2 positional arguments, got {}",
                        pos.len()
                    ));
                }
                let mut acc = if name == "min" {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                };
                for v in &pos {
                    let x = v.as_num(&ctx)?;
                    acc = if name == "min" {
                        acc.min(x)
                    } else {
                        acc.max(x)
                    };
                }
                return finite_result(acc, &ctx);
            }
            "clamp" => {
                let x = get_num(0, "x", None)?;
                let lo = get_num(1, "lo", None)?;
                let hi = get_num(2, "hi", None)?;
                if lo > hi {
                    return Err(format!(
                        "{ctx}: lo ({lo}) must not be greater than hi ({hi})"
                    ));
                }
                // max/min rather than f64::clamp, which panics on a NaN bound.
                return finite_result(x.max(lo).min(hi), &ctx);
            }
            "pow" => {
                let base = get_num(0, "base", None)?;
                let exp = get_num(1, "exp", None)?;
                return finite_result(base.powf(exp), &ctx);
            }
            "rand" => {
                let i = rand_arg(get_num(0, "i", None)?, "i", &ctx)?;
                let seed = rand_arg(get_num(1, "seed", Some(0.0))?, "seed", &ctx)?;
                return Ok(Val::Num(seeded_rand(i, seed)));
            }
            "len" | "sum" => {
                // Both keyword aliases name the same input as position zero.
                if pos.len() + kw.len() > 1 {
                    return Err(format!("{ctx}: multiple values for argument 'xs'"));
                }
                let v = pos
                    .first()
                    .or_else(|| kw.values().next())
                    .ok_or_else(|| format!("{ctx}: missing argument 'xs' (pos 0)"))?;
                let items = match v {
                    Val::List(items) if name == "len" => return Ok(Val::Num(items.len() as f64)),
                    Val::List(items) => items,
                    Val::Str(s) | Val::BareAxis(s) if name == "len" => {
                        return Ok(Val::Num(s.chars().count() as f64));
                    }
                    _ if name == "len" => return Err(format!("{ctx}: expected list or string")),
                    _ => return Err(format!("{ctx}: expected list of numbers")),
                };
                let mut total = 0.0;
                for item in items {
                    total += item.as_num(&ctx)?;
                }
                return finite_result(total, &ctx);
            }
            "bezier" => {
                let ctrl = kw
                    .get("points")
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing control points"))?
                    .as_vec3_list(&ctx)?;
                let segs = whole_count(get_num_any(1, &["segs", "segments"], Some(24.0))?, &ctx)?;
                warn_if_clamped(self.scene, "bezier", "segs", segs, 4, 128);
                let pts = sculta_core::curves::eval_bezier_3d(&ctrl, segs)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::List(
                    pts.into_iter()
                        .map(|p| Val::List(vec![Val::Num(p.x), Val::Num(p.y), Val::Num(p.z)]))
                        .collect(),
                ));
            }
            "nurbs" | "bspline" => {
                let ctrl = kw
                    .get("points")
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing control points"))?
                    .as_vec3_list(&ctx)?;
                let degree = whole_count(get_num_any(1, &["degree", "deg"], Some(3.0))?, &ctx)?;
                let segs = whole_count(get_num_any(2, &["segs", "segments"], Some(32.0))?, &ctx)?;
                warn_if_clamped(self.scene, "nurbs", "segs", segs, 4, 128);
                let weights: Option<Vec<f64>> = kw
                    .get("weights")
                    .map(|v| match v {
                        Val::List(items) => items
                            .iter()
                            .map(|it| it.as_num(&ctx))
                            .collect::<Result<Vec<_>, _>>(),
                        _ => Err(format!("{ctx}: weights must be list of numbers")),
                    })
                    .transpose()?;
                let pts =
                    sculta_core::curves::eval_nurbs_3d(&ctrl, weights.as_deref(), degree, segs)
                        .map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::List(
                    pts.into_iter()
                        .map(|p| Val::List(vec![Val::Num(p.x), Val::Num(p.y), Val::Num(p.z)]))
                        .collect(),
                ));
            }
            "ground_z" => {
                check_positional_slots(pos.len(), &["ground", "x", "y"], &kw, &ctx)?;
                let ground = match kw.get("ground").or_else(|| pos.first()) {
                    Some(Val::Mesh(m)) => m,
                    _ => return Err(format!("{ctx}: ground_z(ground, x, y) needs a terrain mesh")),
                };
                let z = sculta_core::terrain::height_at(ground, get_num(1, "x", None)?, get_num(2, "y", None)?)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::Num(z));
            }
            "clearance" => {
                let (ma, a_name) = if let Some(v) = pos.first() {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names
                            .pos
                            .first()
                            .and_then(|o| o.as_deref())
                            .unwrap_or("a"),
                    )
                } else if let Some(v) = kw.get("a") {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names.kw.get("a").map(String::as_str).unwrap_or("a"),
                    )
                } else {
                    return Err(format!("{ctx}: missing part a"));
                };
                let (mb, b_name) = if let Some(v) = pos.get(1) {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names
                            .pos
                            .get(1)
                            .and_then(|o| o.as_deref())
                            .unwrap_or("b"),
                    )
                } else if let Some(v) = kw.get("b") {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names.kw.get("b").map(String::as_str).unwrap_or("b"),
                    )
                } else {
                    return Err(format!("{ctx}: missing part b"));
                };
                let rep = sculta_core::spatial::clearance(&ma, &mb);
                let mut note = rep.summary(a_name, b_name);
                if let Some(o) = rep.intersecting.then(|| sculta_core::spatial::overlap(&ma, &mb)).flatten() {
                    note.push_str(&format!(" {o}"));
                }
                self.scene.push_note(note);
                return Ok(Val::Num(rep.min_distance));
            }
            "fits" => {
                crate::fit_ops::fits(self.scene, &pos, &kw, &ctx)?;
                return Ok(Val::Bool(true));
            }
            "section" => {
                let (m, part_name) = if let Some(v) = pos.first() {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names
                            .pos
                            .first()
                            .and_then(|o| o.as_deref())
                            .unwrap_or("part"),
                    )
                } else if let Some(v) = kw.get("part") {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names
                            .kw
                            .get("part")
                            .map(String::as_str)
                            .unwrap_or("part"),
                    )
                } else if let Some(v) = kw.get("p") {
                    (
                        v.as_mesh(&ctx)?,
                        arg_names.kw.get("p").map(String::as_str).unwrap_or("part"),
                    )
                } else {
                    return Err(format!("{ctx}: missing part"));
                };
                let z = get_num(1, "z", Some(0.0))?;
                let rep = sculta_core::spatial::section_z(&m, z);
                self.scene.push_note(rep.summary(part_name));
                return Ok(Val::Num(rep.area));
            }
            "features" | "facts" => {
                let (val, part_name) = if let Some(v) = pos.first() {
                    (v, arg_names.pos.first().and_then(|o| o.as_deref()))
                } else if let Some(v) = kw.get("part") {
                    (v, arg_names.kw.get("part").map(String::as_str))
                } else if let Some(v) = kw.get("p") {
                    (v, arg_names.kw.get("p").map(String::as_str))
                } else {
                    return Err(format!("{ctx}: missing part"));
                };
                if let Some(name) = part_name {
                    if let Ok((_, rep)) = self.scene.features(Some(name)) {
                        let count = (rep.planes.len() + rep.cylinders.len()) as f64;
                        let summary = rep.summary(name, self.scene.unit);
                        self.scene.push_note(summary);
                        return Ok(Val::Num(count));
                    }
                }
                let m = val.as_mesh(&ctx)?;
                let rep = sculta_core::features::extract_features(&m);
                let count = (rep.planes.len() + rep.cylinders.len()) as f64;
                self.scene
                    .push_note(rep.summary(part_name.unwrap_or("part"), self.scene.unit));
                return Ok(Val::Num(count));
            }
            "checkpoint" => {
                let tag = pos
                    .first()
                    .or_else(|| kw.get("name"))
                    .or_else(|| kw.get("tag"))
                    .ok_or(format!("{ctx}: missing tag"))?
                    .as_str(&ctx)?;
                self.scene.checkpoint(tag);
                return Ok(Val::Bool(true));
            }
            "rollback" => {
                let tag = pos
                    .first()
                    .or_else(|| kw.get("name"))
                    .or_else(|| kw.get("tag"))
                    .ok_or(format!("{ctx}: missing tag"))?
                    .as_str(&ctx)?;
                self.scene
                    .rollback(tag)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                self.vars.clear();
                for (k, &v) in self.scene.scalars() {
                    self.vars.insert(k.clone(), Val::Num(v));
                }
                return Ok(Val::Bool(true));
            }
            "style" => {
                let name = pos.first().or_else(|| kw.get("name"))
                    .ok_or(format!("{ctx}: which style?"))?
                    .as_str(&ctx)?;
                crate::kit_ops::set_style(self.scene, name, &ctx)?;
                return Ok(Val::Bool(true));
            }
            "units" | "unit" => {
                let name = pos
                    .first()
                    .or_else(|| kw.get("unit"))
                    .or_else(|| kw.get("name"))
                    .ok_or(format!("{ctx}: missing unit name (m, cm, mm, um, in, ft)"))?
                    .as_str(&ctx)?;
                self.scene.unit =
                    sculta_core::Unit::parse(name).map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::Bool(true));
            }
            "bone" => {
                let text = |i: usize, key: &str| -> Result<String, String> {
                    pos.get(i)
                        .or_else(|| kw.get(key))
                        .ok_or(format!("{ctx}: bone(name, parent, head, tail) is missing '{key}'"))?
                        .as_str(&ctx)
                        .map(str::to_string)
                };
                let point = |i: usize, key: &str| -> Result<Vec3, String> {
                    pos.get(i)
                        .or_else(|| kw.get(key))
                        .ok_or(format!("{ctx}: bone(name, parent, head, tail) is missing '{key}'"))?
                        .as_vec3(&ctx)
                };
                let bone = sculta_core::rig::Bone {
                    name: text(0, "name")?,
                    parent: text(1, "parent")?,
                    head: point(2, "head")?.to_array(),
                    tail: point(3, "tail")?.to_array(),
                    rest: None,
                    orient: kw.get("orient").map(|v| v.as_bool(&ctx)).transpose()?.unwrap_or(false),
                };
                if bone.name.is_empty() {
                    return Err(format!("{ctx}: bone name is empty"));
                }
                if self.scene.rig.bone(&bone.name).is_some_and(|b| b.rest.is_some()) {
                    self.scene.rig.move_loaded_bone(&bone).map_err(|e| format!("{ctx}: {e}"))?;
                    return Ok(Val::Bool(true));
                }
                if self.scene.rig.bone(&bone.name).is_some() {
                    return Err(format!("{ctx}: bone '{}' is already defined", bone.name));
                }
                if !bone.parent.is_empty() && self.scene.rig.bone(&bone.parent).is_none() {
                    return Err(format!(
                        "{ctx}: parent '{}' of bone '{}' must be defined first",
                        bone.parent, bone.name
                    ));
                }
                self.scene.rig.bones.push(bone);
                return Ok(Val::Bool(true));
            }
            "bind" => {
                let part = pos
                    .first()
                    .or_else(|| kw.get("part"))
                    .ok_or(format!("{ctx}: bind(part, bone) is missing the part name"))?
                    .as_str(&ctx)?
                    .to_string();
                // bind("shirt", from="body"): the shirt takes the body's bind and, per vertex, the
                // weights of the nearest point on the body's surface.
                if let Some(from) = kw.get("from") {
                    let from = from.as_str(&ctx)?.to_string();
                    if from == part {
                        return Err(format!("{ctx}: bind('{part}', from=...) needs another part"));
                    }
                    let Some(bind) = self.scene.rig.bind.get(&from).cloned() else {
                        return Err(format!("{ctx}: bind('{from}', ...) before taking its weights"));
                    };
                    if self.scene.rig.transfer.contains_key(&from) {
                        return Err(format!("{ctx}: '{from}' takes its own weights from another part; bind from that one"));
                    }
                    if pos.get(1).is_some() || kw.contains_key("bones") || kw.contains_key("bone") {
                        return Err(format!("{ctx}: bind(part, from=...) takes the bones from that part; give no bones"));
                    }
                    self.scene.rig.bind.insert(part.clone(), bind);
                    self.scene.rig.loaded_skins.remove(&part);
                    self.scene.rig.transfer.insert(part, from);
                    return Ok(Val::Bool(true));
                }
                self.scene.rig.transfer.remove(&part);
                self.scene.rig.loaded_skins.remove(&part);
                let bones = pos
                    .get(1)
                    .or_else(|| kw.get("bones"))
                    .or_else(|| kw.get("bone"))
                    .ok_or(format!("{ctx}: bind(part, bone) is missing the bone (or a list of bones)"))?;
                let names: Vec<String> = match bones {
                    // "all": every bone defined so far.
                    Val::Str(s) if s == "all" && self.scene.rig.bone("all").is_none() => {
                        self.scene.rig.bones.iter().map(|b| b.name.clone()).collect()
                    }
                    Val::List(items) => items
                        .iter()
                        .map(|v| v.as_str(&ctx).map(str::to_string))
                        .collect::<Result<_, _>>()?,
                    one => vec![one.as_str(&ctx)?.to_string()],
                };
                for n in &names {
                    if self.scene.rig.bone(n).is_none() {
                        return Err(format!("{ctx}: unknown bone '{n}' (define it with bone(...) first)"));
                    }
                }
                if names.is_empty() {
                    return Err(format!("{ctx}: bind(part, \"all\") needs bones defined first"));
                }
                let bind = if names.len() == 1 {
                    sculta_core::rig::Bind::One(names[0].clone())
                } else {
                    sculta_core::rig::Bind::Many(names)
                };
                if kw.contains_key("falloff") || kw.contains_key("influences") || kw.contains_key("smooth") {
                    let mut skin = sculta_core::rig::Skin::default();
                    if let Some(v) = kw.get("smooth") {
                        skin.smooth = v.as_num(&ctx)?.clamp(0.0, 500.0) as usize;
                        // Smoothed weights blend across joints; allow up to four bones by default.
                        if !kw.contains_key("influences") {
                            skin.influences = 4;
                        }
                    }
                    if let Some(v) = kw.get("falloff") {
                        skin.falloff = v.as_num(&ctx)?;
                    }
                    if let Some(v) = kw.get("influences") {
                        skin.influences = v.as_num(&ctx)?.clamp(0.0, 9.0) as usize;
                    }
                    if skin.falloff.is_nan() || skin.falloff <= 0.0 || !(1..=4).contains(&skin.influences) {
                        return Err(format!("{ctx}: falloff must be above 0 and influences 1 to 4"));
                    }
                    self.scene.rig.skin.insert(part.clone(), skin);
                }
                self.scene.rig.bind.insert(part, bind);
                return Ok(Val::Bool(true));
            }
            // weight("part", "Bone", center, radius, strength=, hardness=) paints a bind.
            "weight" => {
                let arg = |i: usize, key: &str| {
                    pos.get(i)
                        .or_else(|| kw.get(key))
                        .ok_or(format!("{ctx}: weight(part, bone, center, radius) is missing '{key}'"))
                };
                let optional = |i: usize, key: &str, default: f64| -> Result<f64, String> {
                    pos.get(i).or_else(|| kw.get(key)).map_or(Ok(default), |v| v.as_num(&ctx))
                };
                use sculta_core::rig::{paint::other_side, Brush, BrushMode};
                let mode = match kw.get("mode").map(|v| v.as_str(&ctx)).transpose()? {
                    None | Some("add") => BrushMode::Add,
                    Some("erase") => BrushMode::Erase,
                    Some("smooth") => BrushMode::Smooth,
                    Some(other) => return Err(format!("{ctx}: mode '{other}' must be add, erase or smooth")),
                };
                let part = arg(0, "part")?.as_str(&ctx)?.to_string();
                let bone = arg(1, "bone")?.as_str(&ctx)?.to_string();
                let radius = arg(3, "radius")?.as_num(&ctx)?;
                let (strength, hardness) = (optional(4, "strength", 1.0)?, optional(5, "hardness", 0.0)?);
                let centres = arg(2, "center")?.as_vec3_list(&ctx)?;
                let mirror = kw.get("mirror").map_or(Ok(false), |v| v.as_bool(&ctx))?;
                let mut names = vec![(bone.clone(), 1.0)];
                if mirror {
                    names.push((other_side(&bone), -1.0));
                }
                for (name, _) in &names {
                    // A smooth brush evens out all bones at once and needs none.
                    if self.scene.rig.bone(name).is_none() && !(mode == BrushMode::Smooth && name.is_empty()) {
                        return Err(format!("{ctx}: unknown bone '{name}' (define it with bone(...) first)"));
                    }
                }
                if !self.scene.rig.bind.contains_key(&part) {
                    return Err(format!("{ctx}: bind('{part}', ...) before painting it"));
                }
                if radius.is_nan() || radius <= 0.0 {
                    return Err(format!("{ctx}: radius must be above 0"));
                }
                for (bone, side) in names {
                    self.scene.rig.weights.extend(centres.iter().map(|c| Brush {
                        part: part.clone(),
                        bone: bone.clone(),
                        center: [c.x * side, c.y, c.z],
                        radius,
                        strength,
                        hardness,
                        mode,
                    }));
                }
                return Ok(Val::Bool(true));
            }
            // animal_rig(spine=[...], front=[...], back=[...], ...): a skeleton from landmarks.
            "animal_rig" => return self.eval_animal_rig(&kw, &ctx),
            // spring("root", "end", stiffness, drag, gravity, end_length) marks a spring-bone chain.
            "spring" => {
                let mut ends = [""; 2];
                for (i, key) in ["root", "end"].into_iter().enumerate() {
                    let bone = pos
                        .get(i)
                        .or_else(|| kw.get(key))
                        .ok_or(format!("{ctx}: spring(root, end) is missing '{key}'"))?
                        .as_str(&ctx)?;
                    if self.scene.rig.bone(bone).is_none() {
                        return Err(format!("{ctx}: unknown bone '{bone}' (define it with bone(...) first)"));
                    }
                    ends[i] = bone;
                }
                let mut settings = Vec::new();
                for (i, key) in ["stiffness", "drag", "gravity", "end_length"].into_iter().enumerate() {
                    if let Some(v) = pos.get(i + 2).or_else(|| kw.get(key)) {
                        settings.push((key, v.as_num(&ctx)?));
                    }
                }
                self.scene.rig.add_spring(ends[0], ends[1], &settings);
                return Ok(Val::Bool(true));
            }
            // limit("ElbowR", min=(x,y,z), max=(x,y,z)) bounds what reach may turn a bone by.
            "limit" => {
                let arg = |i: usize, key: &str| {
                    pos.get(i).or_else(|| kw.get(key)).ok_or(format!("{ctx}: limit(bone, min=(x,y,z), max=(x,y,z)) is missing '{key}'"))
                };
                let bone = arg(0, "bone")?.as_str(&ctx)?.to_string();
                let min = arg(1, "min")?.as_vec3(&ctx)?.to_array();
                let max = arg(2, "max")?.as_vec3(&ctx)?.to_array();
                self.scene.rig.set_limit(&bone, min, max).map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::Bool(true));
            }
            // shape("smile", "head", variant) or shape("smile", "head", at=, radius=, move=) names a
            // variant of a part: a morph target in rigged exports.
            "shape" => {
                let usage = "shape(name, part, mesh) or shape(name, part, at=(x,y,z), radius=, move=(dx,dy,dz))";
                let arg = |i: usize, key: &str| {
                    pos.get(i).or_else(|| kw.get(key)).ok_or(format!("{ctx}: {usage} is missing '{key}'"))
                };
                let label = arg(0, "name")?.as_str(&ctx)?.to_string();
                let part = arg(1, "part")?.as_str(&ctx)?.to_string();
                if label.trim().is_empty() {
                    return Err(format!("{ctx}: shape name is empty"));
                }
                let base = Arc::clone(self.scene.get_part(&part).map_err(|e| format!("{ctx}: {e}"))?);
                let brush = ["at", "radius", "move", "hardness"].iter().any(|k| kw.contains_key(*k));
                let same = |s: &sculta_core::rig_morph::Shape| s.name == label && s.part == part;
                let old = self.scene.rig.shapes.iter().position(same);
                let shape = if let Some(v) = pos.get(2).or_else(|| kw.get("mesh")) {
                    if brush {
                        return Err(format!("{ctx}: give shape either a mesh or at=, radius= and move=, not both"));
                    }
                    let Val::Mesh(variant) = v else { return Err(format!("{ctx}: {usage}")) };
                    sculta_core::rig_morph::Shape::between(&label, &part, &base, variant).map_err(|e| format!("{ctx}: {e}"))?
                } else {
                    let centres = arg(usize::MAX, "at")?.as_vec3_list(&ctx)?;
                    let radius = arg(usize::MAX, "radius")?.as_num(&ctx)?;
                    let by = arg(usize::MAX, "move")?.as_vec3(&ctx)?;
                    let hardness = kw.get("hardness").map_or(Ok(0.0), |v| v.as_num(&ctx))?.clamp(0.0, 0.999);
                    if !(radius.is_finite() && radius > 0.0) {
                        return Err(format!("{ctx}: radius must be above 0"));
                    }
                    // A second brush with the same name and part adds to the first.
                    let mut shape = match old {
                        Some(i) if self.scene.rig.shapes[i].offsets.len() == base.verts.len() => self.scene.rig.shapes[i].clone(),
                        _ => sculta_core::rig_morph::Shape {
                            name: label.clone(),
                            part: part.clone(),
                            offsets: vec![[0.0; 3]; base.verts.len()],
                        },
                    };
                    let mut touched = false;
                    for (v, offset) in base.verts.iter().zip(&mut shape.offsets) {
                        for c in &centres {
                            let reach = (*v - *c).len() / radius;
                            if reach < 1.0 {
                                let fade = ((1.0 - reach) / (1.0 - hardness)).min(1.0);
                                let amount = fade * fade * (3.0 - 2.0 * fade);
                                *offset = (Vec3::from_array(*offset) + by * amount).to_array();
                                touched = true;
                            }
                        }
                    }
                    if !touched {
                        return Err(format!("{ctx}: shape '{label}' reaches no vertex of part '{part}'; check at= and radius="));
                    }
                    shape
                };
                match old {
                    Some(i) => self.scene.rig.shapes[i] = shape,
                    None => self.scene.rig.shapes.push(shape),
                }
                return Ok(Val::Bool(true));
            }
            // reach("pose", "ElbowR", (x,y,z), bend=(..)) and reach_key("clip", t, ...) solve a limb.
            "reach" | "reach_key" => {
                let is_key = name == "reach_key";
                let usage = if is_key {
                    "reach_key(clip, time, bone, target, bend=)"
                } else {
                    "reach(pose, bone, target, bend=)"
                };
                let arg = |i: usize, key: &str| {
                    pos.get(i)
                        .or_else(|| kw.get(key))
                        .ok_or(format!("{ctx}: {usage} is missing '{key}'"))
                };
                let skip = usize::from(is_key);
                let label = arg(0, if is_key { "clip" } else { "pose" })?.as_str(&ctx)?.to_string();
                let bone = arg(1 + skip, "bone")?.as_str(&ctx)?.to_string();
                let target = arg(2 + skip, "target")?.as_vec3(&ctx)?.to_array();
                let bend = match pos.get(3 + skip).or_else(|| kw.get("bend")) {
                    Some(v) => Some(v.as_vec3(&ctx)?.to_array()),
                    None => None,
                };
                let chain = kw.get("chain").map(|v| whole_count(v.as_num(&ctx)?, &ctx)).transpose()?.unwrap_or(2);
                let twist = kw.get("twist").map(|v| v.as_num(&ctx)).transpose()?.unwrap_or(0.0);
                let direction = |key: &str| kw.get(key).map(|v| v.as_vec3(&ctx).map(|d| d.to_array())).transpose();
                let turn = EndTurn { twist, aim: direction("aim")?, up: direction("up")? };
                let solved = if is_key {
                    let time = arg(1, "time")?.as_num(&ctx)?;
                    self.scene.rig.reach_key(&label, time, &bone, target, bend, chain, turn)
                } else {
                    self.scene.rig.reach_pose(&label, &bone, target, bend, chain, turn)
                };
                solved.map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::Bool(true));
            }
            // reach_path("walk", t0, t1, "Shin", from, to, bend=, fps=30, lift=0) walks the limb's
            // tail along a straight line, solving every frame against the hips as they are keyed.
            "reach_path" => {
                const USAGE: &str = "reach_path(clip, t0, t1, bone, from, to, bend=, fps=30, lift=0)";
                let arg = |i: usize, key: &str| {
                    pos.get(i).or_else(|| kw.get(key)).ok_or(format!("{ctx}: {USAGE} is missing '{key}'"))
                };
                let label = arg(0, "clip")?.as_str(&ctx)?.to_string();
                let span = (arg(1, "t0")?.as_num(&ctx)?, arg(2, "t1")?.as_num(&ctx)?);
                let bone = arg(3, "bone")?.as_str(&ctx)?.to_string();
                let from = arg(4, "from")?.as_vec3(&ctx)?.to_array();
                let to = arg(5, "to")?.as_vec3(&ctx)?.to_array();
                let bend = match pos.get(6).or_else(|| kw.get("bend")) {
                    Some(v) => Some(v.as_vec3(&ctx)?.to_array()),
                    None => None,
                };
                let fps = kw.get("fps").map_or(Ok(30.0), |v| v.as_num(&ctx))?;
                let lift = kw.get("lift").map_or(Ok(0.0), |v| v.as_num(&ctx))?;
                self.scene
                    .rig
                    .reach_path(&label, span, &bone, from, to, bend, fps, lift)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::Bool(true));
            }
            // motion("walk", "kaykit/Walking_A") lays a ready-made humanoid clip onto the rig;
            // motion_pose("aim", "kaykit/Ranged_Bow_Aiming_Idle", 0.5) stores one moment of it.
            "motion" | "motion_pose" => return self.eval_motion(name, &pos, &kw, &ctx),
            // spin("clip", "Prop", axis=y, rpm=600, duration=2.4) turns a bone steadily: two keys
            // whose angle runs on past 180 degrees (keys interpolate the angle as written). A
            // direction axis=(1, 0, -1) takes a key a degree instead (see `spin_keys`).
            "spin" => {
                let usage = "spin(clip, bone, axis=x|y|z|(x,y,z), rpm=, duration=) or turns= instead of rpm";
                let arg = |i: usize, key: &str| {
                    pos.get(i).or_else(|| kw.get(key)).ok_or(format!("{ctx}: {usage} is missing '{key}'"))
                };
                let clip = arg(0, "clip")?.as_str(&ctx)?.to_string();
                let bone = arg(1, "bone")?.as_str(&ctx)?.to_string();
                if self.scene.rig.bone(&bone).is_none() {
                    return Err(format!("{ctx}: unknown bone '{bone}' (define it with bone(...) first)"));
                }
                let axis_arg = arg(2, "axis")?;
                let slanted = matches!(axis_arg, Val::List(_)).then(|| axis_arg.as_vec3(&ctx)).transpose()?;
                let axis = match slanted {
                    Some(_) => 0,
                    None => match axis_arg.as_str(&ctx)? {
                        "x" | "X" => 0,
                        "y" | "Y" => 1,
                        "z" | "Z" => 2,
                        other => {
                            return Err(format!("{ctx}: spin axis must be x, y, z or a direction (x, y, z), not '{other}'"))
                        }
                    },
                };
                let num = |v: Option<&Val>| v.map(|v| v.as_num(&ctx)).transpose();
                let duration = arg(4, "duration")?.as_num(&ctx)?;
                let start = num(kw.get("start"))?.unwrap_or(0.0);
                let from = num(kw.get("from"))?.unwrap_or(0.0);
                let turns = match (num(pos.get(3).or_else(|| kw.get("rpm")))?, num(kw.get("turns"))?) {
                    (Some(rpm), None) => rpm * duration / 60.0,
                    (None, Some(turns)) => turns,
                    _ => return Err(format!("{ctx}: give spin either rpm= or turns=, not both or neither")),
                };
                let numbers = [duration, start, from, turns];
                if numbers.iter().any(|v| !v.is_finite()) || duration <= 0.0 || start < 0.0 {
                    return Err(format!("{ctx}: spin needs finite numbers, duration > 0 and start >= 0"));
                }
                let keys = match slanted {
                    Some(n) => sculta_core::rig::spin_keys(n.to_array(), start, duration, from, 360.0 * turns)
                        .map_err(|e| format!("{ctx}: {e}"))?,
                    None => [(start, from), (start + duration, from + 360.0 * turns)]
                        .into_iter()
                        .map(|(t, deg)| {
                            let mut k = vec![t, 0.0, 0.0, 0.0];
                            k[1 + axis] = deg;
                            k
                        })
                        .collect(),
                };
                let track = self.scene.rig.anims.entry(clip).or_default().tracks.entry(bone).or_default();
                track.extend(keys);
                return Ok(Val::Bool(true));
            }
            // pose("name", "Bone", (rx,ry,rz), ...) stores a named pose.
            // key("clip", time, "Bone", (rx,ry,rz), ...) adds keys to a clip at `time`.
            "pose" | "key" => {
                let is_key = name == "key";
                let label = pos
                    .first()
                    .ok_or(format!("{ctx}: {name}(\"name\", ...) needs a name first"))?
                    .as_str(&ctx)?
                    .to_string();
                let mut rest = &pos[1..];
                let time = if is_key {
                    let t = rest
                        .first()
                        .ok_or(format!("{ctx}: key(\"clip\", time, \"Bone\", (rx,ry,rz), ...) needs a time"))?
                        .as_num(&ctx)?;
                    rest = &rest[1..];
                    t
                } else {
                    0.0
                };
                if rest.is_empty() || rest.len() % 2 != 0 || !kw.is_empty() {
                    return Err(format!(
                        "{ctx}: give pairs of \"Bone\", (rx, ry, rz) or (rx, ry, rz, ox, oy, oz) after the {}",
                        if is_key { "time" } else { "name" }
                    ));
                }
                for pair in rest.chunks(2) {
                    let bone = pair[0].as_str(&ctx)?.to_string();
                    // A number instead of angles is the weight of a shape.
                    if let (true, Val::Num(weight)) = (is_key, &pair[1]) {
                        if !self.scene.rig.shapes.iter().any(|s| s.name == bone) {
                            return Err(format!("{ctx}: unknown shape '{bone}' (define it with shape(...) first)"));
                        }
                        if !(weight.is_finite() && time.is_finite() && time >= 0.0) {
                            return Err(format!("{ctx}: a shape key needs a finite weight and time >= 0"));
                        }
                        let clip = self.scene.rig.anims.entry(label.clone()).or_default();
                        clip.shapes.entry(bone).or_default().push([time, *weight]);
                        continue;
                    }
                    if self.scene.rig.bone(&bone).is_none() {
                        return Err(format!("{ctx}: unknown bone '{bone}' (define it with bone(...) first)"));
                    }
                    let values: Vec<f64> = match &pair[1] {
                        Val::List(v) if v.len() == 3 || v.len() == 6 => {
                            v.iter().map(|x| x.as_num(&ctx)).collect::<Result<_, _>>()?
                        }
                        _ => {
                            return Err(format!(
                                "{ctx}: expected (rx, ry, rz) degrees, optionally followed by (ox, oy, oz)"
                            ))
                        }
                    };
                    if is_key {
                        let mut k = vec![time];
                        k.extend(&values);
                        let clip = self.scene.rig.anims.entry(label.clone()).or_default();
                        clip.tracks.entry(bone).or_default().push(k);
                    } else {
                        self.scene.rig.poses.entry(label.clone()).or_default().insert(bone, values);
                    }
                }
                return Ok(Val::Bool(true));
            }
            "undo" => {
                self.scene.undo().map_err(|e| match e {
                    sculta_core::SceneError::NothingToUndo => format!(
                        "{ctx}: {e}. Undo reverts a whole earlier eval. \
                         Within this script, use checkpoint(\"x\") before editing and rollback(\"x\") to restore it."
                    ),
                    e => format!("{ctx}: {e}"),
                })?;
                self.vars.clear();
                for (k, &v) in self.scene.scalars() {
                    self.vars.insert(k.clone(), Val::Num(v));
                }
                return Ok(Val::Bool(true));
            }
            "del" | "remove" => {
                let target = pos
                    .first()
                    .or_else(|| kw.get("name"))
                    .or_else(|| kw.get("tag"))
                    .ok_or(format!("{ctx}: missing part name"))?
                    .as_str(&ctx)?;
                self.scene
                    .remove_part(target)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                self.vars.remove(target);
                return Ok(Val::Bool(true));
            }
            // Scene-wide glTF export defaults: `pivot("base")`, `smooth(50)`, `flat()` (no mesh argument).
            "pivot" | "smooth" | "flat" if !matches!(pos.first(), Some(Val::Mesh(_))) => {
                match name {
                    "pivot" => {
                        let v = pos.first().or_else(|| kw.get("mode")).ok_or(format!(
                            "{ctx}: missing pivot mode (\"origin\", \"center\", \"base\")"
                        ))?;
                        if kw.contains_key("at") || matches!(v, Val::List(_)) {
                            return Err(format!("{ctx}: a point pivot applies to one part: `part | pivot((x, y, z))`"));
                        }
                        self.scene.export_settings.pivot =
                            sculta_core::Pivot::parse(v.as_str(&ctx)?)
                                .map_err(|e| format!("{ctx}: {e}"))?;
                    }
                    "smooth" => {
                        if kw.contains_key("weighted") || pos.len() > 1 {
                            return Err(format!("{ctx}: the scene default takes only an angle; use `part | smooth(angle, weighted)` per part"));
                        }
                        let angle = kw
                            .get("angle")
                            .or_else(|| pos.first())
                            .map(|v| v.as_num(&ctx))
                            .transpose()?
                            .unwrap_or(sculta_core::mesh::DEFAULT_SMOOTH_ANGLE_DEG);
                        self.scene.export_settings.smooth_deg = Some(angle.clamp(0.0, 180.0));
                    }
                    // Bare `flat()`: parts are flat-shaded unless they call `smooth()` themselves.
                    _ => self.scene.export_settings.smooth_deg = Some(0.0),
                }
                return Ok(Val::Bool(true));
            }
            "group" => {
                let path = pos
                    .first()
                    .or_else(|| kw.get("path"))
                    .or_else(|| kw.get("name"))
                    .ok_or(format!(
                        "{ctx}: missing group path (e.g. group(\"pavilion/drum\", [\"a\", \"b\"]))"
                    ))?
                    .as_str(&ctx)?
                    .to_string();
                let parts_val = kw
                    .get("parts")
                    .or_else(|| kw.get("children"))
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing parts list (e.g. [\"a\", \"b\"])"))?;
                let mut count = 0usize;
                match parts_val {
                    Val::Str(s) | Val::BareAxis(s) => {
                        self.scene
                            .set_part_group(s, &path)
                            .map_err(|e| format!("{ctx}: {e}"))?;
                        count += 1;
                    }
                    Val::List(items) => {
                        for it in items {
                            let pname = it.as_str(&ctx)?;
                            self.scene
                                .set_part_group(pname, &path)
                                .map_err(|e| format!("{ctx}: {e}"))?;
                            count += 1;
                        }
                    }
                    _ => {
                        return Err(format!(
                            "{ctx}: parts must be a part name string or list of part name strings"
                        ))
                    }
                }
                if let Some(v) = kw.get("pivot") {
                    self.scene
                        .set_group_pivot(&path, v.as_pivot(&ctx)?)
                        .map_err(|e| format!("{ctx}: {e}"))?;
                }
                return Ok(Val::Num(count as f64));
            }
            "inst" | "instance" => {
                let proto = kw
                    .get("part")
                    .or_else(|| kw.get("mesh"))
                    .or_else(|| kw.get("proto"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing prototype mesh"))?
                    .as_mesh(&ctx)?;
                let at_val = kw
                    .get("at")
                    .or_else(|| kw.get("pos"))
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing at=(x,y,z) or at=[(x,y,z), ...]"))?;
                let positions: Vec<Vec3> = if let Ok(v) = at_val.as_vec3(&ctx) {
                    vec![v]
                } else {
                    at_val.as_vec3_list(&ctx)?
                };
                let n = positions.len();
                if n == 0 {
                    return Err(format!("{ctx}: at list must not be empty"));
                }
                let rots: Vec<Vec3> = if let Some(rv) = kw
                    .get("rot")
                    .or_else(|| kw.get("rotate"))
                    .or_else(|| pos.get(2))
                {
                    if let Ok(v) = rv.as_vec3(&ctx) {
                        vec![v; n]
                    } else {
                        let list = rv.as_vec3_list(&ctx)?;
                        if list.len() == 1 {
                            vec![list[0]; n]
                        } else if list.len() == n {
                            list
                        } else {
                            return Err(format!(
                                "{ctx}: rot list length ({}) must match at length ({n})",
                                list.len()
                            ));
                        }
                    }
                } else {
                    vec![Vec3::ZERO; n]
                };
                let parse_scale_item = |v: &Val| -> Result<Vec3, String> {
                    if let Ok(s) = v.as_num(&ctx) {
                        if !s.is_finite() || s <= 1e-9 {
                            return Err(format!("{ctx}: scale must be positive (got {s})"));
                        }
                        Ok(Vec3::splat(s))
                    } else {
                        let sv = v.as_vec3(&ctx)?;
                        if sv.x <= 1e-9 || sv.y <= 1e-9 || sv.z <= 1e-9 {
                            return Err(format!("{ctx}: scale components must be positive"));
                        }
                        Ok(sv)
                    }
                };
                let scales: Vec<Vec3> = if let Some(sv) = kw.get("scale").or_else(|| pos.get(3)) {
                    if let Ok(one) = parse_scale_item(sv) {
                        // A flat triple is also one number per instance at n = 3.
                        // Scalars and equal triples give the same result either way.
                        if n == 3 && (one.x != one.y || one.y != one.z) {
                            return Err(format!(
                                "{ctx}: three scale numbers for 3 instances are ambiguous. Use [(s, s, s), ...] for one scale per instance or [(sx, sy, sz)] for one shared scale"
                            ));
                        }
                        vec![one; n]
                    } else if let Val::List(items) = sv {
                        let mut out = Vec::with_capacity(items.len());
                        for it in items {
                            out.push(parse_scale_item(it)?);
                        }
                        if out.len() == 1 {
                            vec![out[0]; n]
                        } else if out.len() == n {
                            out
                        } else {
                            return Err(format!(
                                "{ctx}: scale list length ({}) must match at length ({n})",
                                out.len()
                            ));
                        }
                    } else {
                        return Err(format!("{ctx}: invalid scale value"));
                    }
                } else {
                    vec![Vec3::new(1.0, 1.0, 1.0); n]
                };
                let grp = kw
                    .get("group")
                    .or_else(|| kw.get("parent"))
                    .map(|v| v.as_str(&ctx).map(str::to_string))
                    .transpose()?;
                let default_name = arg_names
                    .pos
                    .first()
                    .and_then(|o| o.as_deref())
                    .or_else(|| arg_names.kw.get("part").map(String::as_str))
                    .or_else(|| arg_names.kw.get("proto").map(String::as_str))
                    .map(|s| s.trim_start_matches('_'))
                    .filter(|s| !s.is_empty())
                    .unwrap_or("inst");
                let inst_name = kw
                    .get("name")
                    .map(|v| v.as_str(&ctx))
                    .transpose()?
                    .unwrap_or(default_name)
                    .to_string();
                let transforms: Vec<sculta_core::instancing::Trs> = (0..n)
                    .map(|i| {
                        sculta_core::instancing::Trs::from_translation_rot_deg_scale(
                            positions[i],
                            rots[i],
                            scales[i],
                        )
                    })
                    .collect();
                let added = self
                    .scene
                    .add_instances(inst_name, proto, transforms, grp)
                    .map_err(|e| self.map_scene_err(&ctx, e))?;
                return Ok(Val::Num(added as f64));
            }
            "between" => {
                let a = kw
                    .get("a")
                    .or_else(|| pos.first())
                    .ok_or_else(|| {
                        format!("{ctx}: missing first face selector (e.g. between(top, sides))")
                    })?
                    .as_str(&ctx)?;
                let b = kw
                    .get("b")
                    .or_else(|| pos.get(1))
                    .ok_or_else(|| {
                        format!("{ctx}: missing second face selector (e.g. between(top, sides))")
                    })?
                    .as_str(&ctx)?;
                FaceSelector::parse_simple(a).map_err(|e| format!("{ctx}: {e}"))?;
                FaceSelector::parse_simple(b).map_err(|e| format!("{ctx}: {e}"))?;
                return Ok(Val::Str(format!("between:{a},{b}")));
            }
            "decal_anchor" | "anchor" if !matches!(pos.first(), Some(Val::Mesh(_))) => {
                let part_opt = kw.get("part").map(|v| v.as_str(&ctx)).transpose()?;
                let target_mesh = match part_opt {
                    Some(p) => self.scene.get_part(p).ok(),
                    None => self
                        .scene
                        .last_part_name()
                        .and_then(|p| self.scene.get_part(p).ok()),
                };
                let anchor = parse_decal_anchor_val(
                    &pos,
                    &kw,
                    target_mesh.map(std::sync::Arc::as_ref),
                    &ctx,
                )?;
                self.scene
                    .add_part_decal_anchor(part_opt, anchor)
                    .map_err(|e| self.map_scene_err(&ctx, e))?;
                return Ok(Val::Bool(true));
            }
            "collider" => {
                let src = kw
                    .get("part")
                    .or_else(|| kw.get("mesh"))
                    .or_else(|| pos.first())
                    .ok_or_else(|| format!("{ctx}: collider(part, n=4) needs a part name or mesh"))?
                    .clone();
                let (mesh, default_name) = match &src {
                    Val::Str(pname) => (
                        self.scene
                            .get_part(pname)
                            .map(|m| (**m).clone())
                            .map_err(|e| self.map_scene_err(&ctx, e))?,
                        Some(pname.clone()),
                    ),
                    other => ((*self.mesh_or_union(other.clone(), &ctx)?).clone(), None),
                };
                let base = match kw.get("name").or_else(|| pos.get(1)) {
                    Some(v) => v.as_str(&ctx)?.to_string(),
                    None => default_name.ok_or_else(|| {
                        format!("{ctx}: collider(mesh, name=\"prop\") needs name= when given a mesh")
                    })?,
                };
                let n = kw
                    .get("n")
                    .or_else(|| kw.get("pieces"))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(4.0);
                if !n.is_finite() || !(1.0..=64.0).contains(&n) {
                    return Err(format!("{ctx}: n must be between 1 and 64 (got {n})"));
                }
                let op_id = self.scene.next_op();
                let hulls = sculta_core::hull::convex_decompose(&mesh, n as usize, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                for (i, h) in hulls.into_iter().enumerate() {
                    self.scene
                        .set_part(format!("{base}_{i}_convcolonly"), h)
                        .map_err(|e| self.map_scene_err(&ctx, e))?;
                }
                return Ok(Val::Bool(true));
            }
            "fracture" => {
                let src = kw
                    .get("part")
                    .or_else(|| kw.get("mesh"))
                    .or_else(|| pos.first())
                    .ok_or_else(|| format!("{ctx}: fracture(part, n=8) needs a part name or mesh"))?
                    .clone();
                let (mesh, default_name) = match &src {
                    Val::Str(pname) => (
                        self.scene
                            .get_part(pname)
                            .map(|m| (**m).clone())
                            .map_err(|e| self.map_scene_err(&ctx, e))?,
                        Some(pname.clone()),
                    ),
                    other => ((*self.mesh_or_union(other.clone(), &ctx)?).clone(), None),
                };
                let base = match kw.get("name") {
                    Some(v) => v.as_str(&ctx)?.to_string(),
                    None => default_name.ok_or_else(|| {
                        format!("{ctx}: fracture(mesh, name=\"rock\") needs name= when given a mesh")
                    })?,
                };
                let n = kw
                    .get("n")
                    .or_else(|| kw.get("pieces"))
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(8.0);
                let max = sculta_core::fracture::MAX_PIECES as f64;
                if !n.is_finite() || n.fract() != 0.0 || !(2.0..=max).contains(&n) {
                    return Err(format!("{ctx}: n must be a whole number from 2 to {max} (got {n})"));
                }
                let seed = kw.get("seed").map(|v| v.as_num(&ctx)).transpose()?.unwrap_or(0.0);
                let focus = kw.get("at").or_else(|| kw.get("focus")).map(|v| v.as_vec3(&ctx)).transpose()?;
                let grain = kw.get("grain").map(|v| v.as_vec3(&ctx)).transpose()?.unwrap_or(Vec3::Z);
                let stretch = kw.get("stretch").map(|v| v.as_num(&ctx)).transpose()?.unwrap_or(1.0);
                if !stretch.is_finite() || !(1.0..=12.0).contains(&stretch) {
                    return Err(format!("{ctx}: stretch must be from 1 to 12 (got {stretch})"));
                }
                // `pattern="radial"` (or "glass"): spokes and rings around `at`, for panes.
                let radial = match kw.get("pattern").map(|v| v.as_str(&ctx)).transpose()? {
                    None | Some("voronoi") => false,
                    Some("radial") | Some("glass") => true,
                    Some(other) => {
                        return Err(format!(
                            "{ctx}: pattern must be \"voronoi\" or \"radial\" (got \"{other}\")"
                        ))
                    }
                };
                // Cut faces get their own material: `inner=(r,g,b)`, or the outside colour darkened.
                let outer = mesh.materials.first().cloned().unwrap_or_default();
                let color = match kw.get("inner") {
                    Some(v) => v.as_rgba(&ctx)?,
                    None => {
                        let c = outer.color;
                        [c[0] * 0.62, c[1] * 0.6, c[2] * 0.58, c[3]]
                    }
                };
                let roughness =
                    kw.get("inner_roughness").map(|v| v.as_num(&ctx)).transpose()?.unwrap_or(0.95) as f32;
                let inner = sculta_core::Material {
                    name: format!("{}_inner", if outer.name == "default" { base.as_str() } else { outer.name.as_str() }),
                    color: color.map(|c| c.clamp(0.0, 1.0)),
                    metallic: 0.0,
                    roughness: roughness.clamp(0.0, 1.0),
                    ..Default::default()
                };
                let mut src_mesh = mesh;
                if src_mesh.materials.is_empty() {
                    src_mesh.materials.push(outer);
                }
                let inner_idx = src_mesh.materials.len() as u16;
                src_mesh.materials.push(inner);
                let opts = sculta_core::fracture::FractureOpts {
                    pieces: n as usize,
                    seed: seed.abs() as u64,
                    focus,
                    stretch,
                    grain,
                    radial,
                };
                let op_id = self.scene.next_op();
                let chunks = sculta_core::fracture::fracture(&src_mesh, &opts, Some(inner_idx), op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                let group = format!("{base}_frags");
                for (i, c) in chunks.into_iter().enumerate() {
                    let pname = format!("{base}_frag{i}");
                    self.scene.set_part(pname.clone(), c).map_err(|e| self.map_scene_err(&ctx, e))?;
                    self.scene.set_part_group(&pname, &group).map_err(|e| self.map_scene_err(&ctx, e))?;
                }
                return Ok(Val::Bool(true));
            }
            "split" => {
                crate::joint_ops::split(self.scene, &pos, &kw, &ctx)?;
                return Ok(Val::Bool(true));
            }
            "marker" => {
                let mname = kw
                    .get("name")
                    .or_else(|| pos.first())
                    .ok_or_else(|| format!("{ctx}: marker(name, at=(x,y,z), rot=(rx,ry,rz), bone=\"Bone\") needs a name"))?
                    .as_str(&ctx)?
                    .to_string();
                let v3 = |keys: &[&str], idx: usize| -> Result<Option<Vec3>, String> {
                    keys.iter()
                        .find_map(|k| kw.get(*k))
                        .or_else(|| pos.get(idx))
                        .map(|v| v.as_vec3(&ctx))
                        .transpose()
                };
                let at = v3(&["at", "pos"], 1)?.unwrap_or(Vec3::ZERO);
                let rot_deg = v3(&["rot", "rotate"], 2)?.unwrap_or(Vec3::ZERO);
                let bone = kw.get("bone").or_else(|| pos.get(3)).map(|v| v.as_str(&ctx)).transpose()?.map(str::to_string);
                self.scene
                    .set_marker(&mname, sculta_core::SceneMarker { at, rot_deg, bone })
                    .map_err(|e| self.map_scene_err(&ctx, e))?;
                return Ok(Val::Bool(true));
            }
            // Functional call equivalents of pipeline ops: e.g. cut(base, cyl(...)), bevel(nut, top_rim, 0.1)
            "add" | "union" | "cut" | "sub" | "diff" | "intersect" | "bevel" | "shell"
            | "extrude" | "inset" | "subsurf" | "subdiv" | "move" | "translate" | "rot"
            | "rotate" | "scale" | "align_z0" | "align" | "on" | "place_on" | "mirror"
            | "pattern_linear" | "pattern_radial" | "array" | "radial" | "mat" | "material"
            | "color" | "decimate" | "lod" | "hull" | "smooth" | "flat" | "solidify" | "deform"
            | "unwrap" | "uv" | "uv_project" | "retopo" | "tangents" | "decal_anchor" | "anchor" | "vcolor"
            | "bake_color" | "remesh" | "bisect" | "pivot" | "blend" | "offset" | "paint"
            | "flatten" | "raise" | "dig" | "ground_color" | "layer" | "mask" | "decal" | "lettering"
            | "line" => {
                if pos.is_empty() {
                    return Err(format!("{ctx}: requires target mesh as first argument (or use `mesh | {name}(...)`)"));
                }
                let mut rest = pos;
                let mut first = rest.remove(0);
                // `blend([a, b, c], k=)`: the first mesh is the base, the rest are blended into it.
                if name == "blend" && rest.is_empty() && !kw.contains_key("other") {
                    if let Val::List(items) = first {
                        let mut meshes = mesh_list(items, &ctx)?;
                        first = Val::Mesh(Arc::new(meshes.remove(0)));
                        rest.push(Val::List(meshes.into_iter().map(|m| Val::Mesh(Arc::new(m))).collect()));
                    }
                }
                let was_list = matches!(first, Val::List(_));
                let base = self.mesh_or_union(first, &ctx)?;
                // `union([a, b, c])` / `add([a, b, c])`: the list is the whole operation.
                if was_list && rest.is_empty() && kw.is_empty() && matches!(name, "add" | "union") {
                    return Ok(Val::Mesh(base));
                }
                let out = self.apply_pipe_op(base, name, rest, kw, line)?;
                return Ok(Val::Mesh(Arc::new(out)));
            }
            _ => {}
        }

        let op_id = self.scene.next_op();
        let mut mesh = match name {
            "box" => {
                let sx = get_num_any(0, &["sx", "x", "w", "width"], None)?;
                let sy = get_num_any(1, &["sy", "y", "d", "depth"], Some(sx))?;
                let sz = get_num_any(2, &["sz", "z", "h", "height"], Some(sy))?;
                if !sx.is_finite()
                    || !sy.is_finite()
                    || !sz.is_finite()
                    || sx <= 1e-9
                    || sy <= 1e-9
                    || sz <= 1e-9
                {
                    return Err(format!(
                        "{ctx}: box requires finite dimensions > 1e-9 (sx={sx}, sy={sy}, sz={sz})"
                    ));
                }
                sculta_core::primitives::make_box(sx, sy, sz, op_id)
            }
            "cyl" | "cylinder" | "prism" => {
                let r = get_num_any(0, &["r", "radius"], None)?;
                let h = get_num_any(1, &["h", "height", "len", "length"], None)?;
                if !r.is_finite() || !h.is_finite() || r <= 1e-9 || h <= 1e-9 {
                    return Err(format!(
                        "{ctx}: cyl requires positive radius and height (r={r}, h={h})"
                    ));
                }
                let segs = whole_count(
                    get_num_any(2, &["segs", "segments", "sides"], Some(32.0))?,
                    &ctx,
                )?;
                warn_if_clamped(self.scene, "cyl", "segs", segs, 3, 128);
                let mut m = sculta_core::primitives::make_cylinder(r, h, segs, op_id);
                orient_along_axis(&mut m, kw.get("axis").or_else(|| pos.get(3)), &ctx)?;
                m
            }
            "cone" | "frustum" => {
                let r0 = get_num_any(0, &["r0", "r_bot", "r_bottom"], None)?;
                let r1 = get_num_any(1, &["r1", "r_top"], None)?;
                let h = get_num_any(2, &["h", "height"], None)?;
                if !h.is_finite()
                    || h <= 1e-9
                    || !r0.is_finite()
                    || !r1.is_finite()
                    || r0 < 0.0
                    || r1 < 0.0
                    || r0.max(r1) <= 1e-9
                {
                    return Err(format!("{ctx}: cone requires positive height and at least one positive radius (r0={r0}, r1={r1}, h={h})"));
                }
                let segs = whole_count(get_num_any(3, &["segs", "segments"], Some(32.0))?, &ctx)?;
                warn_if_clamped(self.scene, "cone", "segs", segs, 3, 128);
                let mut m = sculta_core::primitives::make_cone(r0, r1, h, segs, op_id);
                orient_along_axis(&mut m, kw.get("axis"), &ctx)?;
                m
            }
            "sphere" => {
                let r = get_num_any(0, &["r", "radius"], None)?;
                if !r.is_finite() || r <= 1e-9 {
                    return Err(format!("{ctx}: sphere requires positive radius (r={r})"));
                }
                let segs = whole_count(get_num_any(1, &["segs", "segments"], Some(32.0))?, &ctx)?;
                warn_if_clamped(self.scene, "sphere", "segs", segs, 4, 96);
                // rings= sets the latitude bands explicitly, so a low-poly ball
                // (e.g. segs=6, rings=4) is possible; the default keeps at least 12.
                let rings = match kw.get("rings") {
                    Some(v) => {
                        let n = whole_count(v.as_num(&ctx)?, &ctx)?;
                        warn_if_clamped(self.scene, "sphere", "rings", n, 3, 48);
                        n
                    }
                    None => (segs / 2).max(12),
                };
                sculta_core::primitives::make_sphere(r, segs, rings, op_id)
            }
            "icosphere" => {
                let r = get_num_any(0, &["r", "radius"], None)?;
                let level = get_num_any(1, &["subdiv", "subdivisions", "level", "levels"], Some(1.0))?;
                make_icosphere(r, level, op_id, &ctx)?
            }
            "torus" => {
                let maj = get_num_any(0, &["R", "major"], None)?;
                let min = get_num_any(1, &["r", "minor"], None)?;
                sculta_core::primitives::validate_torus_radii(maj, min).map_err(|e| format!("{ctx}: {e}"))?;
                let segs = whole_count(get_num_any(2, &["segs", "segments"], Some(32.0))?, &ctx)?;
                warn_if_clamped(self.scene, "torus", "segs", segs, 3, 96);
                // rings= sets the tube's cross-section segments explicitly, so a
                // low-poly ring (e.g. segs=8, rings=4) is possible; the default keeps at least 12.
                let rings = match kw.get("rings") {
                    Some(v) => {
                        let n = whole_count(v.as_num(&ctx)?, &ctx)?;
                        warn_if_clamped(self.scene, "torus", "rings", n, 3, 48);
                        n
                    }
                    None => (segs / 2).max(12),
                };
                sculta_core::primitives::make_torus(maj, min, segs, rings, op_id)
            }
            "revolve" => {
                let prof_val = kw
                    .get("profile")
                    .or_else(|| kw.get("points"))
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing profile list"))?;
                let prof = prof_val.as_vec2_list(&ctx)?;
                let segs = whole_count(get_num_any(1, &["segs", "segments"], Some(32.0))?, &ctx)?;
                warn_if_clamped(self.scene, "revolve", "segs", segs, 3, 128);
                let (mesh, warning) = sculta_core::primitives::make_revolve_with_warning(&prof, segs, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                if let Some(msg) = warning {
                    self.scene.push_warning(format!("line {line}: {msg}"));
                }
                mesh
            }
            "arc_tube" => {
                let center = if let Some(v) = kw
                    .get("center")
                    .or_else(|| kw.get("at"))
                    .or_else(|| pos.first())
                {
                    v.as_vec3(&ctx)?
                } else {
                    Vec3::ZERO
                };
                let rx = get_num_any(1, &["rx", "r_x"], None)?;
                let rz = get_num_any(2, &["rz", "r_z"], Some(rx))?;
                let start = get_num_any(3, &["start", "start_deg", "a0"], Some(-90.0))?;
                let end = get_num_any(4, &["end", "end_deg", "a1"], Some(90.0))?;
                let r = get_num_any(5, &["r", "tube_r", "radius"], Some(0.08))?;
                let segs = whole_count(
                    get_num_any(6, &["segs", "segments", "arc_segs"], Some(16.0))?,
                    &ctx,
                )?;
                warn_if_clamped(self.scene, "arc_tube", "segs", segs, 4, 128);
                sculta_core::primitives::make_arc_tube(
                    center, rx, rz, start, end, r, segs, 12, op_id,
                )
                .map_err(|e| format!("{ctx}: {e}"))?
            }
            "tube" => {
                let pts = kw
                    .get("points")
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing points"))?
                    .as_vec3_list(&ctx)?;
                // `r=[r0, r1, ...]` is one radius per point; `r=[(a0, b0), ...]` is one oval per point.
                let r_arg = kw.get("r").or_else(|| kw.get("radius")).or_else(|| pos.get(1));
                let (radii, ovals) = match r_arg {
                    Some(Val::List(items)) if items.iter().any(|v| matches!(v, Val::List(_))) => {
                        let pair = |v: &Val| -> Result<(f64, f64), String> {
                            match v {
                                Val::List(p) if p.len() == 2 => Ok((p[0].as_num(&ctx)?, p[1].as_num(&ctx)?)),
                                _ => Err(format!("{ctx}: r= takes one number per point or one (a, b) oval per point, not a mix")),
                            }
                        };
                        (None, Some(items.iter().map(pair).collect::<Result<Vec<(f64, f64)>, String>>()?))
                    }
                    Some(Val::List(items)) => {
                        (Some(items.iter().map(|v| v.as_num(&ctx)).collect::<Result<Vec<f64>, _>>()?), None)
                    }
                    _ => (None, None),
                };
                let up = kw.get("up").map(|v| v.as_vec3(&ctx)).transpose()?;
                let r = if radii.is_some() || ovals.is_some() { 0.0 } else { get_num_any(1, &["r", "radius"], Some(0.08))? };
                let segs = whole_count(get_num_any(2, &["segs", "segments"], Some(12.0))?, &ctx)?;
                warn_if_clamped(self.scene, "tube", "segs", segs, 6, 64);
                let closed = kw
                    .get("closed")
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                let overlap = kw.get("overlap").map(|v| v.as_bool(&ctx)).transpose()?.unwrap_or(false);
                if up.is_some() && ovals.is_none() {
                    return Err(format!("{ctx}: up= applies only to oval sections, r=[(a, b), ...]"));
                }
                match (radii, ovals) {
                    (_, Some(_)) if closed => return Err(format!("{ctx}: a closed tube has one radius, not oval sections")),
                    (_, Some(ovals)) => {
                        let up = up.unwrap_or(Vec3::Z);
                        sculta_core::primitives::make_oval_tube(&pts, &ovals, up, segs, overlap, op_id)
                    }
                    (Some(_), None) if closed => return Err(format!("{ctx}: a closed tube has one radius, not a list")),
                    (Some(radii), None) => sculta_core::primitives::make_tapered_tube(&pts, &radii, segs, overlap, op_id),
                    (None, None) => sculta_core::primitives::make_tube_overlapping(&pts, r, segs, closed, overlap, op_id),
                }
                .map_err(|e| format!("{ctx}: {e}"))?
            }
            "extrude2d" => {
                let pts = kw
                    .get("points")
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing points"))?
                    .as_vec2_list(&ctx)?;
                let z0 = get_num(1, "z0", Some(0.0))?;
                let z1 = get_num(2, "z1", Some(1.0))?;
                if let Some(holes_v) = kw.get("holes") {
                    let mut holes: Vec<Vec<(f64, f64)>> = Vec::new();
                    if let Val::List(items) = holes_v {
                        for h in items {
                            holes.push(h.as_vec2_list(&ctx)?);
                        }
                    } else {
                        return Err(format!("{ctx}: holes must be list of 2D polygons"));
                    }
                    sculta_core::curves::make_extrude_2d_with_holes(&pts, &holes, z0, z1, op_id)
                        .map_err(|e| format!("{ctx}: {e}"))?
                } else {
                    sculta_core::primitives::make_extrude_2d(&pts, z0, z1, op_id)
                        .map_err(|e| format!("{ctx}: {e}"))?
                }
            }
            "pipe" | "hollow_cyl" => {
                let r_out = get_num_any(0, &["r_out", "ro", "outer", "r"], None)?;
                let r_in = get_num_any(1, &["r_in", "ri", "inner"], None)?;
                let h = get_num_any(2, &["h", "height", "len", "length"], None)?;
                let segs = whole_count(get_num_any(3, &["segs", "segments"], Some(32.0))?, &ctx)?;
                warn_if_clamped(self.scene, "pipe", "segs", segs, 3, 128);
                let mut m = sculta_core::primitives::make_pipe(r_out, r_in, h, segs, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                orient_along_axis(&mut m, kw.get("axis").or_else(|| pos.get(4)), &ctx)?;
                m
            }
            "loft" => {
                let secs_val = kw
                    .get("sections")
                    .or_else(|| kw.get("profiles"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing sections [(z, [(x,y),...]), ...]"))?;
                let mut sections: Vec<(f64, Vec<(f64, f64)>)> = Vec::new();
                if let Val::List(items) = secs_val {
                    for it in items {
                        if let Val::List(pair) = it {
                            if pair.len() == 2 {
                                let z = pair[0].as_num(&ctx)?;
                                let poly = pair[1].as_vec2_list(&ctx)?;
                                sections.push((z, poly));
                                continue;
                            }
                        }
                        return Err(format!(
                            "{ctx}: each loft section must be (z, [(x,y), ...])"
                        ));
                    }
                } else {
                    return Err(format!("{ctx}: sections must be a list"));
                }
                let exact = kw
                    .get("exact")
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                let k0 = sections.first().map(|(_, p)| p.len()).unwrap_or(0);
                let all_same_k = k0 >= 3 && sections.iter().all(|(_, p)| p.len() == k0);
                let segs = if exact {
                    0
                } else {
                    let s = whole_count(get_num_any(1, &["segs", "segments"], Some(24.0))?, &ctx)?;
                    if !all_same_k {
                        warn_if_clamped(self.scene, "loft", "segs", s, 8, 128);
                    }
                    // Zero is reserved for explicit exact mode in the kernel.
                    s.clamp(8, 128)
                };
                let thickness = get_num_any(2, &["thickness", "t", "wall"], Some(0.0))?;
                let align = kw
                    .get("align")
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(true);
                sculta_core::primitives::make_loft_ext(&sections, segs, thickness, align, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?
            }
            "sheet" => {
                let rows_val = kw
                    .get("rows")
                    .or_else(|| kw.get("grid"))
                    .or_else(|| kw.get("points"))
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing 3D point grid [[(x,y,z),...], ...]"))?;
                let mut grid: Vec<Vec<Vec3>> = Vec::new();
                if let Val::List(row_vals) = rows_val {
                    for rv in row_vals {
                        grid.push(rv.as_vec3_list(&ctx)?);
                    }
                } else {
                    return Err(format!("{ctx}: rows must be a list of 3D point lists"));
                }
                let thickness = get_num_any(1, &["thickness", "t", "wall"], Some(0.02))?;
                let wrap_u = kw
                    .get("wrap_u")
                    .or_else(|| kw.get("closed"))
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                sculta_core::primitives::make_sheet(&grid, thickness, wrap_u, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?
            }
            "mesh" => {
                let points = kw
                    .get("points")
                    .or_else(|| kw.get("pts"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing points [(x,y,z),...]"))?
                    .as_vec3_list(&ctx)?;
                let Some(Val::List(rows)) = kw.get("faces").or_else(|| pos.get(1)) else {
                    return Err(format!("{ctx}: missing faces, a list of point index lists [[0,1,2],...]"));
                };
                let mut faces = Vec::with_capacity(rows.len());
                for row in rows {
                    let Val::List(corners) = row else {
                        return Err(format!("{ctx}: each face is a list of point indices"));
                    };
                    let mut face = Vec::with_capacity(corners.len());
                    for c in corners {
                        face.push(match c {
                            Val::Num(n) if *n >= 0.0 && n.fract() == 0.0 => *n as usize,
                            _ => return Err(format!("{ctx}: a point index is a whole number from 0")),
                        });
                    }
                    faces.push(face);
                }
                sculta_core::primitives::make_mesh(&points, &faces, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?
            }
            "thread" | "helix" => {
                let r_min = get_num_any(0, &["r_minor", "r_min", "r_in", "r0", "r"], None)?;
                let r_maj =
                    get_num_any(1, &["r_major", "r_maj", "r_out", "r1"], Some(r_min * 1.15))?;
                let pitch = get_num_any(2, &["pitch", "p"], Some(r_min * 0.3))?;
                let turns = get_num_any(3, &["turns", "n"], Some(4.0))?;
                let segs = whole_count(get_num_any(4, &["segs", "segments"], Some(28.0))?, &ctx)?;
                warn_if_clamped(self.scene, "thread", "segs", segs, 12, 96);
                if turns.is_finite() && turns * sculta_core::primitives::THREAD_RINGS_PER_PITCH as f64 > sculta_core::primitives::THREAD_MAX_RINGS as f64 {
                    let per = sculta_core::primitives::THREAD_MAX_RINGS as f64 / turns;
                    self.scene.push_warning(format!(
                        "thread: turns={turns} exceeds full resolution ({} turns); only {per:.1} rings per pitch, the profile is under-sampled: stack shorter thread() segments",
                        sculta_core::primitives::THREAD_MAX_RINGS / sculta_core::primitives::THREAD_RINGS_PER_PITCH
                    ));
                }
                sculta_core::primitives::make_thread(r_min, r_maj, pitch, turns, segs, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?
            }
            "sweep" => {
                let prof = kw
                    .get("profile")
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing 2D profile"))?
                    .as_vec2_list(&ctx)?;
                let path = kw
                    .get("path")
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing 3D path"))?
                    .as_vec3_list(&ctx)?;
                let closed = kw
                    .get("closed")
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                let scale_end = kw
                    .get("scale_end")
                    .or_else(|| kw.get("taper"))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(1.0);
                let twist_deg = kw
                    .get("twist")
                    .or_else(|| kw.get("twist_deg"))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                let up = kw.get("up").map(|v| v.as_vec3(&ctx)).transpose()?;
                if let Some(v) = kw.get("scale") {
                    if kw.contains_key("scale_end") || kw.contains_key("taper") {
                        return Err(format!("{ctx}: use scale= or scale_end=, not both"));
                    }
                    let shape = || format!("{ctx}: scale is a list with a number or a (width, thickness) pair for each path point, or fewer spread evenly along the path");
                    let Val::List(items) = v else { return Err(shape()) };
                    let keys: Vec<(f64, f64)> = items
                        .iter()
                        .map(|item| match item {
                            Val::List(p) if p.len() == 2 => Ok((p[0].as_num(&ctx)?, p[1].as_num(&ctx)?)),
                            Val::Num(n) => Ok((*n, *n)),
                            _ => Err(shape()),
                        })
                        .collect::<Result<_, _>>()?;
                    if keys.len() < 2 {
                        return Err(shape());
                    }
                    let scales = sculta_core::curves::spread_along(&keys, &path);
                    sculta_core::curves::make_sweep_scaled(&prof, &path, &scales, twist_deg, closed, up, op_id)
                        .map_err(|e| format!("{ctx}: {e}"))?
                } else if up.is_some() {
                    let last = path.len().saturating_sub(1).max(1) as f64;
                    let scales: Vec<(f64, f64)> =
                        (0..path.len()).map(|i| 1.0 + (scale_end - 1.0) * i as f64 / last).map(|s| (s, s)).collect();
                    sculta_core::curves::make_sweep_scaled(&prof, &path, &scales, twist_deg, closed, up, op_id)
                        .map_err(|e| format!("{ctx}: {e}"))?
                } else if (scale_end - 1.0).abs() > 1e-6 || twist_deg.abs() > 1e-6 {
                    sculta_core::curves::make_sweep_advanced(
                        &prof, &path, scale_end, twist_deg, closed, op_id,
                    )
                    .map_err(|e| format!("{ctx}: {e}"))?
                } else {
                    sculta_core::primitives::make_sweep(&prof, &path, closed, op_id)
                        .map_err(|e| format!("{ctx}: {e}"))?
                }
            }
            "text3d" | "text" => {
                let txt = kw
                    .get("text")
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing text string"))?
                    .as_str(&ctx)?;
                let h = get_num_any(1, &["size", "h", "height"], Some(0.5))?;
                let d = get_num_any(2, &["depth", "d", "t"], Some(0.1))?;
                let mesh = sculta_core::primitives::make_text_3d(txt, h, d, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                if txt.chars().any(|c| c.is_ascii_lowercase()) {
                    self.scene.push_warning(format!(
                        "{ctx}: lowercase letters in \"{txt}\" are drawn as capitals (the built-in font has capitals only)"
                    ));
                }
                mesh
            }
            name if crate::ornament_ops::CALLS.contains(&name) => crate::ornament_ops::make(name, &pos, &kw, &ctx, op_id)?,
            name if crate::joint_ops::CALLS.contains(&name) => crate::joint_ops::make(name, &pos, &kw, &ctx, op_id)?,
            name if crate::kit_ops::CALLS.contains(&name) => crate::kit_ops::make(self.scene, name, &pos, &kw, &ctx, op_id)?,
            "terrain" => {
                let noise = match kw.get("noise") {
                    Some(Val::List(layers)) => layers.iter().map(|l| point2(l, &ctx)).collect::<Result<Vec<_>, _>>()?,
                    Some(_) => return Err(format!("{ctx}: noise is a list of (frequency, height) pairs")),
                    None => Vec::new(),
                };
                let seed = kw.get("seed").map(|v| v.as_num(&ctx)).transpose()?.unwrap_or(0.0);
                let heights = kw.get("heights").map(|v| point2(v, &ctx)).transpose()?;
                let together = || format!("{ctx}: heightmap=\"file.png\" and heights=(black, white) go together");
                let units = 1.0 / self.scene.unit.meters_per_unit();
                let heightmap = match kw.get("heightmap") {
                    Some(v) => {
                        let path = v.as_str(&ctx)?;
                        let fail = |e: String| format!("{ctx}: heightmap '{path}': {e}");
                        let bytes = self.scene.read_asset_bytes(path, sculta_core::terrain::MAX_HEIGHTMAP_BYTES)
                            .map_err(|e| format!("{ctx}: heightmap: {e}"))?;
                        let map = sculta_core::terrain::HeightMap::read(&bytes).map_err(fail)?;
                        // A survey knows its own heights, in metres.
                        let own = map.survey.as_ref().map(|s| (s.heights.0 * units, s.heights.1 * units));
                        if let Some(s) = map.survey.as_ref().filter(|s| s.filled > 0) {
                            let (w, h) = map.points();
                            self.scene.push_warning(format!(
                                "{ctx}: '{path}' has no height at {} of its {} points; they are filled in from those around them", s.filled, w * h
                            ));
                        }
                        let heights = heights.or(own).ok_or_else(together)?;
                        Some((map, heights))
                    }
                    None if heights.is_some() => return Err(together()),
                    None => None,
                };
                let survey = heightmap.as_ref().and_then(|(map, _)| Some((map.points(), map.survey.as_ref()?.size)));
                let size = match (kw.get("size").or_else(|| pos.first()), survey) {
                    (Some(v), _) => point2(v, &ctx)?,
                    (None, Some((_, Some((x, y))))) => (x * units, y * units),
                    (None, Some((_, None))) => return Err(format!("{ctx}: the survey does not say how many metres it covers (its positions may be in degrees); give size=(x, y)")),
                    (None, None) => return Err(format!("{ctx}: terrain(size=(x, y), cells=(nx, ny), noise=[(frequency, height), ...])")),
                };
                let cells = match (kw.get("cells").or_else(|| pos.get(1)), survey) {
                    (Some(v), _) => point2(v, &ctx)?,
                    // As fine as the survey, or as fine as a terrain may be.
                    (None, Some(((w, h), _))) => {
                        let (x, y) = ((w - 1) as f64, (h - 1) as f64);
                        let less = (sculta_core::terrain::MAX_TERRAIN_CELLS as f64 / (x * y)).sqrt().min(1.0);
                        ((x * less).floor().max(1.0), (y * less).floor().max(1.0))
                    }
                    (None, None) => (64.0, 64.0),
                };
                let reach = kw.get("reach").map(|v| v.as_num(&ctx)).transpose()?;
                let anchor = match kw.get("anchor") {
                    Some(v) => Some(sculta_core::terrain::Anchor {
                        at: point2(v, &ctx)?,
                        reach: reach.unwrap_or(size.0.min(size.1) / 10.0),
                    }),
                    None if reach.is_some() => return Err(format!("{ctx}: reach needs anchor=(x, y)")),
                    None => None,
                };
                let spec = sculta_core::terrain::TerrainSpec {
                    size,
                    cells: (
                        whole_count_named(cells.0, "cells x", &ctx)?,
                        whole_count_named(cells.1, "cells y", &ctx)?,
                    ),
                    noise,
                    ridged: kw.get("ridged").map(|v| v.as_bool(&ctx)).transpose()?.unwrap_or(false),
                    seed: whole_count_named(seed, "seed", &ctx)? as u32,
                    skirt: kw.get("skirt").map(|v| v.as_num(&ctx)).transpose()?.unwrap_or(1.0),
                    uv_scale: self.scene.unit.meters_per_unit(),
                    heightmap,
                    anchor,
                };
                sculta_core::terrain::make_terrain(&spec, op_id).map_err(|e| format!("{ctx}: {e}"))?
            }
            "gear" => {
                let teeth = whole_count_named(
                    get_num_any(0, &["teeth", "z", "n"], None)?,
                    "teeth (z)",
                    &ctx,
                )?;
                let module = get_num_any(1, &["module", "m"], Some(1.0))?;
                let h = get_num_any(2, &["h", "height"], Some(1.0))?;
                let pa = get_num_any(3, &["pressure_angle", "pa"], Some(20.0))?;
                let bore = get_num_any(4, &["bore", "bore_r"], Some(0.0))?;
                sculta_core::primitives::make_gear(teeth, module, h, pa, bore, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))?
            }
            "load_scene" | "load_solid" => {
                let path = kw
                    .get("path")
                    .or_else(|| pos.first())
                    .ok_or_else(|| format!("{ctx}: missing GLB path or asset"))?
                    .as_str(&ctx)?;
                let yup = kw
                    .get("yup")
                    .or_else(|| pos.get(1))
                    .map(|value| value.as_bool(&ctx))
                    .transpose()?;
                let mut warnings = sculta_core::import::GlbImportWarnings::default();
                if name == "load_solid" {
                    let parts = self.scene.load_glb_parts_with_warnings(path, yup, &mut warnings)
                        .map_err(|e| format!("{ctx}: {e}"))?;
                    let mesh = sculta_core::import::union_glb_parts(parts)
                        .map_err(|e| format!("{ctx}: {e}"))?;
                    if let Some(w) = warnings.message() {
                        self.scene.push_warning(format!("{ctx}: {w}"));
                    }
                    mesh
                } else {
                    let frames = kw.get("frames").map(|v| v.as_bool(&ctx)).transpose()?.unwrap_or(false);
                    let names = self.scene.import_glb_scene_with_warnings(path, yup, frames, &mut warnings)
                        .map_err(|err| self.map_scene_err(&ctx, err))?;
                    if let Some(w) = warnings.message() {
                        self.scene.push_warning(format!("{ctx}: {w}"));
                    }
                    for part in names {
                        self.vars.remove(&part);
                    }
                    return Ok(Val::Bool(true));
                }
            }
            // load_rig("hero.glb") brings in the skeleton, weights and clips of a skinned file with
            // its parts; parts=false puts the weights on parts that are here already.
            "load_rig" => {
                let path = kw
                    .get("path")
                    .or_else(|| pos.first())
                    .ok_or_else(|| format!("{ctx}: missing GLB path or asset"))?
                    .as_str(&ctx)?;
                let parts = kw.get("parts").or_else(|| pos.get(1)).map_or(Ok(true), |v| v.as_bool(&ctx))?;
                let mut warnings = sculta_core::import::GlbImportWarnings::default();
                let (moved, notes) =
                    self.scene.import_rig(path, parts, &mut warnings).map_err(|err| self.map_scene_err(&ctx, err))?;
                for note in warnings.message().into_iter().chain(notes) {
                    self.scene.push_warning(format!("{ctx}: {note}"));
                }
                let rig = &self.scene.rig;
                let note = format!("{ctx}: {} bones, {} clips, moving {}", rig.bones.len(), rig.anims.len(), if moved.is_empty() { "no parts".to_string() } else { moved.join(", ") });
                self.scene.push_note(note);
                if parts {
                    for part in moved {
                        self.vars.remove(&part);
                    }
                }
                return Ok(Val::Bool(true));
            }
            // retarget("Walk", from="mocap.glb") takes a clip of another skeleton over to this one.
            "retarget" => {
                let text = |i: usize, key: &str| {
                    let v = pos.get(i).or_else(|| kw.get(key));
                    v.ok_or(format!("{ctx}: retarget(clip, from=\"file.glb\") is missing '{key}'"))?.as_str(&ctx)
                };
                let (clip, path) = (text(0, "clip")?, text(1, "from")?);
                let pairs = |key: &str| -> Result<Vec<(String, String)>, String> {
                    let wrong = || format!("{ctx}: {key} is a list of pairs of names, such as [(\"Hips\", \"pelvis\")]");
                    let Some(value) = kw.get(key) else { return Ok(Vec::new()) };
                    let Val::List(items) = value else { return Err(wrong()) };
                    let pair = |v: &[Val]| match v {
                        [Val::Str(a), Val::Str(b)] => Ok((a.clone(), b.clone())),
                        _ => Err(wrong()),
                    };
                    if let [Val::Str(_), Val::Str(_)] = items.as_slice() {
                        return Ok(vec![pair(items)?]);
                    }
                    items.iter().map(|v| if let Val::List(v) = v { pair(v) } else { Err(wrong()) }).collect()
                };
                let options = sculta_core::retarget::RetargetOptions {
                    name: kw.get("name").map(|v| v.as_str(&ctx).map(str::to_string)).transpose()?,
                    map: pairs("map")?,
                    free_feet: !kw.get("feet").map_or(Ok(true), |v| v.as_bool(&ctx))?,
                    hands: pairs("hands")?,
                };
                let done = self.scene.retarget(clip, path, &options).map_err(|err| self.map_scene_err(&ctx, err))?;
                let slide = done.slide_mm.map_or(String::new(), |mm| format!(", feet on the ground slide at most {mm:.1} mm"));
                self.scene.push_note(format!(
                    "{ctx}: clip '{}' on {} bones, hip movement x{:.3}{slide}",
                    done.clip, done.bones, done.scale
                ));
                if !done.unused.is_empty() {
                    self.scene.push_warning(format!("{ctx}: no bone here takes the keys of {}", done.unused.join(", ")));
                }
                for (hand, mm) in done.short {
                    self.scene.push_warning(format!("{ctx}: '{hand}' cannot reach its marker, by up to {mm:.0} mm"));
                }
                return Ok(Val::Bool(true));
            }
            "load" | "import" => {
                let path_or_key = kw
                    .get("path")
                    .or_else(|| kw.get("file"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing path/asset string"))?
                    .as_str(&ctx)?;
                let yup = kw
                    .get("yup")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?;
                let mut warnings = sculta_core::import::GlbImportWarnings::default();
                let mesh = self.scene.load_asset_mesh_with_warnings(path_or_key, yup, &mut warnings)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                if let Some(w) = warnings.message() {
                    self.scene.push_warning(format!("{ctx}: {w}"));
                }
                mesh
            }
            _ => {
                // Some names are both a call and a pipe op (group, anchor): list each once.
                let mut known: Vec<&str> = CALL_NAMES.to_vec();
                known.extend(PIPE_OP_NAMES.iter().filter(|op| !CALL_NAMES.contains(op)));
                return Err(format!(
                    "{ctx}: unknown function '{name}'{}",
                    unknown_name_hint(name, &known)
                ));
            }
        };

        // Optional placement kwargs common to all primitives: rot=, at= (single OR multi-point!), z0=
        if let Some(rot) = kw.get("rot").or_else(|| kw.get("rotate")) {
            let rv = rot.as_vec3(&ctx)?;
            mesh.rotate_deg(rv.x, rv.y, rv.z);
        }
        if name != "arc_tube" {
            if let Some(at) = kw.get("at").or_else(|| kw.get("center")) {
                let pts = at.as_vec3_list(&ctx)?;
                if pts.len() > MAX_BATCH_POINTS {
                    let key = if kw.contains_key("at") { "at" } else { "center" };
                    return Err(format!(
                        "{ctx}: {key}=[...] count {} exceeds limit ({MAX_BATCH_POINTS}). \
                         For separate copies of one shape, use inst(shape, at=[...])",
                        pts.len()
                    ));
                }
                if pts.len() == 1 {
                    mesh.translate(pts[0]);
                } else if pts.len() > 1 {
                    let base = mesh;
                    let base_bb = base.aabb();
                    let mut combined = PolyMesh::new();
                    let mut inst_bbs: Vec<Aabb> = Vec::with_capacity(pts.len());
                    for p in pts {
                        let mut inst = base.clone();
                        inst.translate(p);
                        let ibb = if base_bb.is_valid() {
                            Aabb {
                                min: base_bb.min + p,
                                max: base_bb.max + p,
                            }
                        } else {
                            inst.aabb()
                        };
                        if combined.faces.is_empty() {
                            combined = inst;
                        } else if inst_bbs.iter().any(|b| b.overlaps(&ibb, 1e-5)) {
                            combined = sculta_core::boolean::boolean_op(
                                &combined,
                                &inst,
                                BoolOp::Union,
                                None,
                                op_id,
                            )
                            .map_err(|e| format!("{ctx}: {e}"))?;
                        } else {
                            combined.append_mesh(&inst);
                        }
                        if self.scene.max_faces_per_part > 0
                            && combined.faces.len() > self.scene.max_faces_per_part
                        {
                            return Err(format!(
                                "{ctx}: at=[...] exceeded face limit ({} > {})",
                                combined.faces.len(),
                                self.scene.max_faces_per_part
                            ));
                        }
                        inst_bbs.push(ibb);
                    }
                    combined.placement_count = inst_bbs.len();
                    mesh = combined;
                }
            }
        }
        if name != "extrude2d" {
            if let Some(z0v) = kw.get("z0") {
                let z0 = z0v.as_num(&ctx)?;
                let bb = mesh.aabb();
                if bb.is_valid() {
                    mesh.translate(Vec3::new(0.0, 0.0, z0 - bb.min.z));
                }
            }
        }
        Ok(Val::Mesh(Arc::new(mesh)))
    }

    /// `animal_rig(spine=[(x,y,z), ...], head=, tail=, front=, back=, wing=, fin=, ...)`.
    #[inline(never)]
    fn eval_animal_rig(&mut self, kw: &HashMap<String, Val>, ctx: &str) -> Result<Val, String> {
        let list = |key: &str| kw.get(key).map_or(Ok(Vec::new()), |v| v.as_vec3_list(&format!("{ctx}: {key}=")));
        let marks = sculta_core::rig::animal::Landmarks {
            spine: list("spine")?,
            neck: list("neck")?,
            head: list("head")?,
            jaw: list("jaw")?,
            ear: list("ear")?,
            tail: list("tail")?,
            front: list("front")?,
            back: list("back")?,
            wing: list("wing")?,
            fin: list("fin")?,
            dorsal: list("dorsal")?,
        };
        self.scene.rig.add_animal(&marks).map_err(|e| format!("{ctx}: {e}"))?;
        Ok(Val::Bool(true))
    }

    /// `at=`, `radius=`, `strength=`, `hardness=`, `flat=` and `mirror=` of `vcolor` and `mat`.
    #[inline(never)]
    fn color_brush(kw: &HashMap<String, Val>, ctx: &str) -> Result<Option<sculta_core::ops::ColorBrush>, String> {
        let Some(at) = kw.get("at") else {
            return match ["radius", "strength", "hardness", "flat", "mirror"].iter().find(|k| kw.contains_key(**k)) {
                Some(k) => Err(format!("{ctx}: {k}= belongs to a brush, which also needs at=")),
                None => Ok(None),
            };
        };
        let mut at = at.as_vec3_list(ctx)?;
        let radius = kw.get("radius").ok_or(format!("{ctx}: a brush needs radius="))?.as_num(ctx)?;
        let num = |key: &str, default: f64| kw.get(key).map_or(Ok(default), |v| v.as_num(ctx));
        if kw.get("mirror").map_or(Ok(false), |v| v.as_bool(ctx))? {
            at.extend(at.clone().into_iter().map(|p| Vec3::new(-p.x, p.y, p.z)));
        }
        Ok(Some(sculta_core::ops::ColorBrush {
            at,
            radius,
            strength: num("strength", 1.0)?,
            hardness: num("hardness", 0.0)?,
            flat: kw.get("flat").map_or(Ok(false), |v| v.as_bool(ctx))?,
        }))
    }

    /// `motion(...)` and `motion_pose(...)`. Kept out of `eval_call_inner`, whose stack frame is
    /// repeated at every level of a nested expression.
    #[inline(never)]
    fn eval_motion(&mut self, name: &str, pos: &[Val], kw: &HashMap<String, Val>, ctx: &str) -> Result<Val, String> {
        use sculta_core::motion;
        let is_pose = name == "motion_pose";
        let usage = if is_pose {
            "motion_pose(pose, source, t, mirror=, bones=)"
        } else {
            "motion(clip, source, at=, speed=, start=, end=, mirror=, in_place=, bones=)"
        };
        let arg = |i: usize, key: &str| {
            pos.get(i).or_else(|| kw.get(key)).ok_or(format!("{ctx}: {usage} is missing '{key}'"))
        };
        let label = arg(0, if is_pose { "pose" } else { "clip" })?.as_str(ctx)?.to_string();
        let source = arg(1, "source")?.as_str(ctx)?;
        let from = kw.get("from").map(|v| v.as_str(ctx)).transpose()?;
        let num = |key: &str, default: f64| kw.get(key).map_or(Ok(default), |v| v.as_num(ctx));
        let flag = |key: &str| kw.get(key).map_or(Ok(false), |v| v.as_bool(ctx));
        let opts = motion::MotionOptions {
            at: num("at", 0.0)?,
            speed: num("speed", 1.0)?,
            start: num("start", 0.0)?,
            end: kw.get("end").map(|v| v.as_num(ctx)).transpose()?,
            mirror: flag("mirror")?,
            in_place: flag("in_place")?,
            bones: match kw.get("bones") {
                None => Vec::new(),
                Some(Val::List(items)) => {
                    items.iter().map(|v| v.as_str(ctx).map(str::to_string)).collect::<Result<_, _>>()?
                }
                Some(one) => vec![one.as_str(ctx)?.to_string()],
            },
        };
        use sculta_core::rig::animal;
        if animal::is_animal(source) && !source.to_ascii_lowercase().ends_with(".glb") && !self.scene.assets.contains_key(source) {
            if from.is_some() {
                return Err(format!("{ctx}: from= names a clip inside a .glb file; '{source}' is not one"));
            }
            let clip = animal::find(source).map_err(|e| format!("{ctx}: {e}"))?;
            let done = if is_pose {
                let t = pos.get(2).or_else(|| kw.get("t")).map_or(Ok(0.0), |v| v.as_num(ctx))?;
                self.scene.rig.add_animal_motion_pose(&label, clip, t, &opts)
            } else {
                self.scene.rig.add_animal_motion(&label, clip, &opts).map(drop)
            };
            done.map_err(|e| format!("{ctx}: {e}"))?;
            return Ok(Val::Bool(true));
        }
        let loaded;
        let clip = if source.to_ascii_lowercase().ends_with(".glb") || self.scene.assets.contains_key(source) {
            loaded = self.scene.load_motions(source).and_then(|c| motion::pick(c, from)).map_err(|e| format!("{ctx}: {e}"))?;
            &loaded
        } else if from.is_some() {
            return Err(format!("{ctx}: from= names a clip inside a .glb file; '{source}' is not one"));
        } else {
            motion::find(source).map_err(|e| format!("{ctx}: {e}"))?
        };
        let done = if is_pose {
            let t = pos.get(2).or_else(|| kw.get("t")).map_or(Ok(0.0), |v| v.as_num(ctx))?;
            self.scene.rig.add_motion_pose(&label, clip, t, &opts)
        } else {
            self.scene.rig.add_motion(&label, clip, &opts).map(drop)
        };
        done.map_err(|e| format!("{ctx}: {e}"))?;
        Ok(Val::Bool(true))
    }

    /// A mesh, or a list of meshes taken as their boolean union, so
    /// `[cyl(...) for i in range(n)] | flat()` and `add([a, b])` work.
    fn mesh_or_union(&mut self, v: Val, ctx: &str) -> Result<Arc<PolyMesh>, String> {
        match v {
            Val::List(items) => {
                let mut meshes = mesh_list(items, ctx)?;
                let first = meshes.remove(0);
                if meshes.is_empty() {
                    return Ok(Arc::new(first));
                }
                let op_id = self.scene.next_op();
                let (out, events) = sculta_core::boolean::with_tool_nudge_report(|| {
                    sculta_core::boolean::boolean_batch(&first, &meshes, BoolOp::Union, None, op_id)
                })
                .map_err(|e| format!("{ctx}: {e}"))?;
                self.accept_list_union_nudges(ctx, &first, &meshes, &events)?;
                Ok(Arc::new(out))
            }
            Val::Mesh(m) => Ok(m),
            other => other.as_mesh(ctx).map(Arc::new),
        }
    }

    /// Check the tool shifts of a list union, as a pipe op checks its own. A strict failure names
    /// the part being assigned, the statement line and the first list item whose union shifts.
    fn accept_list_union_nudges(
        &mut self,
        ctx: &str,
        first: &PolyMesh,
        rest: &[PolyMesh],
        events: &[sculta_core::boolean::ToolNudge],
    ) -> Result<(), String> {
        if events.is_empty() {
            return Ok(());
        }
        let target = self.current_target.clone().unwrap_or_else(|| "result".to_string());
        let line = self.stmt_line;
        let context = format!("line {line}: {target} = [list union]");
        let Err(err) = self.scene.accept_boolean_nudges(&context, &target, events) else {
            return Ok(());
        };
        let item = self.first_shifting_item(first, rest);
        let total = rest.len() + 1;
        let which = match item {
            Some(2) => format!("list item 2 of {total} needs a shifted tool to join item 1"),
            Some(i) => format!("list item {i} of {total} needs a shifted tool to join items 1-{}", i - 1),
            None => format!("the union of the {total} list items needs a shifted tool"),
        };
        let via = if ctx.starts_with(&format!("line {line}:")) { String::new() } else { format!(", via {ctx}") };
        let typed = crate::LangError::InvariantViolation {
            context: format!("line {line}: '{target}', {which}{via}"),
            part: target,
            reason: match err {
                sculta_core::SceneError::InvariantViolation { reason, .. } => reason,
                other => other.to_string(),
            },
        };
        let msg = typed.to_string();
        self.invariant_err = Some(typed);
        Err(msg)
    }

    /// Union the items one by one and return the 1-based index of the first whose union needs a
    /// shifted tool. Only runs after a strict failure.
    fn first_shifting_item(&mut self, first: &PolyMesh, rest: &[PolyMesh]) -> Option<usize> {
        let mut acc = first.clone();
        for (i, item) in rest.iter().enumerate() {
            let op_id = self.scene.next_op();
            let (next, events) = sculta_core::boolean::with_tool_nudge_report(|| {
                sculta_core::boolean::boolean_batch(&acc, std::slice::from_ref(item), BoolOp::Union, None, op_id)
            })
            .ok()?;
            if events.iter().any(|e| e.kind.perturbs_result()) {
                return Some(i + 2);
            }
            acc = next;
        }
        None
    }

    /// `front` and `back` are selectors for the -y and +y directions, but `sheet` also uses them
    /// as face tags. Warn when the bare word picks other faces than the tag does (#920).
    fn warn_shadowed_tag(&mut self, mesh: &PolyMesh, selector: &str, op: &str, line: usize) {
        for atom in selector.split([',', '(', ')']) {
            let atom = atom.trim();
            let atom = atom
                .strip_prefix("between:")
                .or_else(|| atom.strip_prefix("on:"))
                .unwrap_or(atom)
                .trim()
                .to_ascii_lowercase();
            let (tag, dir, sel) = match atom.as_str() {
                "front" => ("front", "-y", FaceSelector::Front),
                "back" => ("back", "+y", FaceSelector::Back),
                _ => continue,
            };
            let tagged = FaceSelector::Tag(tag.to_string()).select(mesh);
            // A part that also has `left`/`right` tags (box, heightfield) uses all these words as
            // direction labels, so after a rotation the bare word still reads as a direction.
            if tagged.is_empty()
                || tagged == sel.select(mesh)
                || mesh.faces.iter().any(|f| f.has_tag("left") || f.has_tag("right"))
            {
                continue;
            }
            let part = match self.current_target.as_deref() {
                Some(part) => format!(" ('{part}')"),
                None => String::new(),
            };
            self.scene.push_warning(format!(
                "line {line}{part}: {op}(): '{atom}' selects the faces facing {dir}, not the faces tagged \"{tag}\"; write \"tag:{tag}\" for the tagged faces (or \"{dir}\" to silence this)"
            ));
        }
    }

    /// Run [`Self::warn_shadowed_tag`] on the selector argument of a pipe operation, if it has one.
    fn warn_shadowed_op_selector(
        &mut self,
        mesh: &PolyMesh,
        op_name: &str,
        pos: &[Val],
        kw: &HashMap<String, Val>,
        line: usize,
    ) {
        let selector = match op_name {
            "bevel" => kw.get("edges").or_else(|| kw.get("select")).or_else(|| pos.first()),
            "extrude" | "inset" => kw.get("faces").or_else(|| pos.first()),
            "mat" | "material" | "color" => kw.get("faces").or_else(|| kw.get("tag")),
            "vcolor" | "bake_color" => kw.get("faces"),
            "uv_project" => kw.get("faces").or_else(|| pos.get(1)),
            "unwrap" | "uv" => kw.get("islands"),
            _ => None,
        };
        let selectors = match selector {
            Some(Val::List(items)) => items.as_slice(),
            Some(one) => std::slice::from_ref(one),
            None => &[],
        };
        for selector in selectors {
            if let Val::Str(selector) = selector {
                self.warn_shadowed_tag(mesh, selector, op_name, line);
            }
        }
    }

    fn apply_pipe_op(
        &mut self,
        mesh: Arc<PolyMesh>,
        op_name: &str,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        line: usize,
    ) -> Result<PolyMesh, String> {
        let (mut out, certs) = self.apply_pipe_op_certified(mesh, None, op_name, pos, kw, line)?;
        if let Some((si, mf)) = certs {
            out.add_certificates(si, mf);
        }
        Ok(out)
    }

    /// Voxel SDF build behind `blend` and `offset`; picks a voxel size when none is given.
    #[expect(clippy::too_many_arguments, reason = "mirrors the SdfSpec fields of the two ops that share it")]
    fn sdf_build(
        &mut self,
        ctx: &str,
        inputs: &[PolyMesh],
        k: f64,
        offset: f64,
        clip: Option<&PolyMesh>,
        round: f64,
        voxel: f64,
        ks: &[f64],
        op_id: u32,
    ) -> Result<PolyMesh, String> {
        let mut bb = Aabb::empty();
        for m in inputs {
            for &v in &m.verts {
                bb.include(v);
            }
        }
        let diag = bb.size().len().max(1e-4);
        let voxel = if voxel > 0.0 {
            voxel
        } else {
            let mut v = diag / 100.0;
            if k > 0.0 {
                v = v.min(k * 0.5);
            }
            if offset != 0.0 {
                v = v.min(offset.abs() / 1.5);
            }
            if round > 0.0 {
                v = v.min(round * 0.75);
            }
            v.max(diag / 400.0)
        };
        // A raised face limit is a request for more detail, so the grid may grow too.
        let lifted = self.scene.max_faces_per_part == 0 || self.scene.max_faces_per_part > 200_000;
        let max_nodes = if lifted { sculta_core::sdf::MAX_NODES_LARGE } else { sculta_core::sdf::MAX_NODES };
        let spec = sculta_core::sdf::SdfSpec { inputs, k, offset, clip, round, voxel, max_nodes, ks };
        let (mesh, report) = sculta_core::sdf::build(&spec, op_id).map_err(|e| format!("{ctx}: {e}"))?;
        if report.coarsened {
            self.scene.push_warning(format!(
                "{ctx}: voxel_size {voxel:.4} needed too many cells; used {:.4} ({} nodes)",
                report.voxel, report.nodes
            ));
        }
        if report.lost > 0.02 {
            self.scene.push_warning(format!(
                "{ctx}: {:.0}% of the surface is thinner than the voxels ({:.4}) and is missing or has holes; use a smaller voxel_size or thicker pieces",
                (report.lost * 100.0).max(1.0),
                report.voxel
            ));
        }
        Ok(mesh)
    }

    /// `paint(shape, at=, dir=, size=, mat=, ...)` on one or more points.
    fn paint_op(
        &mut self,
        ctx: &str,
        mesh: PolyMesh,
        pos: &[Val],
        kw: &HashMap<String, Val>,
        op_id: u32,
    ) -> Result<PolyMesh, String> {
        use sculta_core::paint::{arc_points, paint, PaintSpec, Shape2d};
        let shape_name = kw
            .get("shape")
            .or_else(|| pos.first())
            .map(|v| v.as_str(ctx))
            .transpose()?
            .unwrap_or("circle")
            .to_lowercase();
        let size: Option<(f64, f64)> = match kw.get("size") {
            None => None,
            Some(Val::List(v)) if v.len() == 2 => Some((v[0].as_num(ctx)?, v[1].as_num(ctx)?)),
            Some(v) => {
                let n = v.as_num(ctx)?;
                Some((n, n))
            }
        };
        let need_size = || size.ok_or(format!("{ctx}: paint(\"{shape_name}\") needs size="));
        let width = num_kw(kw, &["width", "w"], ctx)?;
        let points = kw
            .get("points")
            .or_else(|| kw.get("pts"))
            .map(|v| v.as_vec2_list(ctx))
            .transpose()?
            .map(|p| p.into_iter().map(|(a, b)| [a, b]).collect::<Vec<_>>());
        let need_points = || points.clone().ok_or(format!("{ctx}: paint(\"{shape_name}\") needs points=[(u,v),...]"));
        let shape = match shape_name.as_str() {
            "circle" | "dot" => Shape2d::Circle { r: need_size()?.0 * 0.5 },
            "ellipse" | "oval" => {
                let (w, h) = need_size()?;
                Shape2d::Ellipse { rx: w * 0.5, ry: h * 0.5 }
            }
            "ring" | "rim" => {
                let (w, h) = need_size()?;
                let lw = width.unwrap_or(0.15 * w.min(h));
                Shape2d::Ring { rx: (w - lw) * 0.5, ry: (h - lw) * 0.5, w: lw }
            }
            "stroke" | "line" | "capsule" => Shape2d::Stroke { pts: need_points()?, w: width.unwrap_or(0.006) },
            "arc" | "smile" | "brow" => {
                let (w, sag) = match (size, num_kw(kw, &["sag"], ctx)?) {
                    (Some((w, _)), Some(sag)) => (w, sag),
                    (Some((w, h)), None) if kw.get("size").is_some_and(|v| matches!(v, Val::List(_))) => (w, h),
                    (Some((w, _)), None) => (w, w * 0.25),
                    (None, _) => return Err(format!("{ctx}: paint(\"arc\") needs size=width or size=(width, sag)")),
                };
                Shape2d::Stroke { pts: arc_points(w, sag, 16), w: width.unwrap_or(0.006) }
            }
            "polygon" | "poly" => Shape2d::Polygon { pts: need_points()? },
            other => {
                return Err(format!(
                    "{ctx}: unknown paint shape '{other}' (circle|dot, ellipse|oval, ring, stroke|line, arc|smile|brow, polygon)"
                ))
            }
        };
        let v3 = |key: &str, default: Vec3| -> Result<Vec3, String> {
            kw.get(key).map(|v| v.as_vec3(ctx)).transpose().map(|v| v.unwrap_or(default))
        };
        let dir = v3("dir", Vec3::Y)?;
        let up = v3("up", Vec3::Z)?;
        let rot_deg = num_kw(kw, &["rot"], ctx)?.unwrap_or(0.0);
        let depth = num_kw(kw, &["depth"], ctx)?.unwrap_or(0.0);
        let mat_name = kw
            .get("mat")
            .or_else(|| kw.get("material"))
            .map(|v| v.as_str(ctx))
            .transpose()?
            .unwrap_or("paint")
            .to_string();
        let mut color = kw.get("color").map(|v| v.as_rgba(ctx)).transpose()?.unwrap_or([0.08, 0.07, 0.07, 1.0]);
        for c in &mut color {
            *c = c.clamp(0.0, 1.0);
        }
        let emissive = match kw.get("emissive") {
            Some(v) => {
                let e = v.as_vec3(ctx)?;
                [e.x as f32, e.y as f32, e.z as f32].map(|c| c.clamp(0.0, 1.0))
            }
            None => [0.0; 3],
        };
        let material = sculta_core::Material {
            name: mat_name,
            color,
            roughness: num_kw(kw, &["roughness"], ctx)?.unwrap_or(0.6).clamp(0.0, 1.0) as f32,
            metallic: num_kw(kw, &["metallic"], ctx)?.unwrap_or(0.0).clamp(0.0, 1.0) as f32,
            emissive,
            ..sculta_core::Material::default()
        };
        let ats = kw
            .get("at")
            .ok_or(format!("{ctx}: paint needs at=(x,y,z) or at=[(x,y,z), ...]"))?
            .as_vec3_list(ctx)?;
        if ats.len() > MAX_BATCH_POINTS {
            return Err(format!("{ctx}: {} paint points exceed the limit ({MAX_BATCH_POINTS})", ats.len()));
        }
        let mut out = mesh;
        if kw.get("texture").map(|v| v.as_bool(ctx)).transpose()?.unwrap_or(false) {
            use sculta_core::marks::{Art, Mark, Place};
            if let Some(key) = ["mat", "material", "emissive"].into_iter().find(|k| kw.contains_key(*k)) {
                return Err(format!("{ctx}: {key}= is for paint with a material of its own; texture=true draws into the one that is there"));
            }
            shape.validate()?;
            let reach = if depth > 0.0 { depth } else { shape.extent() };
            let places = ats.iter().map(|at| Place::on(&out, *at, dir, up, rot_deg, [1.0, 1.0, reach])).collect::<Result<_, _>>();
            let places = places.map_err(|e| format!("{ctx}: {e}"))?;
            let layer = sculta_core::layers::Layer {
                mark: Some(Mark::Stamp { art: Art::Shape(shape), places }),
                ..sculta_core::layers::Layer::of(&material, &shape_name)
            };
            out.add_mark(&layer, atlas_size(kw, ctx)?, None).map_err(|e| format!("{ctx}: {e}"))?;
            return Ok(out);
        }
        if kw.contains_key("atlas") {
            return Err(format!("{ctx}: atlas= needs texture=true"));
        }
        for at in ats {
            let spec = PaintSpec { shape: shape.clone(), at, dir, up, rot_deg, depth, material: material.clone() };
            let (m, n) = paint(&out, &spec, op_id).map_err(|e| format!("{ctx}: {e}"))?;
            if n == 0 {
                self.scene.push_warning(format!(
                    "{ctx}: paint at ({:.3}, {:.3}, {:.3}) is smaller than the faces it falls on and painted nothing; subsurf or use a finer voxel_size first",
                    at.x, at.y, at.z
                ));
            }
            out = m;
        }
        Ok(out)
    }

    fn apply_pipe_op_certified(
        &mut self,
        mesh: Arc<PolyMesh>,
        known_certs: Option<(bool, bool)>,
        op_name: &str,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        line: usize,
    ) -> Result<(PolyMesh, Option<(bool, bool)>), String> {
        self.warn_shadowed_op_selector(&mesh, op_name, &pos, &kw, line);
        let (res, events) = sculta_core::boolean::with_tool_nudge_report(|| {
            if is_boolean_op(op_name) {
                let cuts_socket = matches!(op_name, "cut" | "sub" | "diff")
                    && pos.first().or_else(|| kw.get("other")).is_some_and(has_socket);
                self.apply_boolean_op_certified(mesh, known_certs, op_name, pos, kw, line).map(|(m, certs)| {
                    if cuts_socket {
                        crate::joint_ops::check_socket_wall(self.scene, &m, &format!("line {line}: | {op_name}()"));
                    }
                    (m, Some(certs))
                })
            } else {
                self.apply_pipe_op_inner(Arc::unwrap_or_clone(mesh), op_name, pos, kw, line)
                    .map(|m| (m, None))
            }
        })
        .map_err(|err| attach_topic_usage_hint(op_name, err))?;
        if !events.is_empty() {
            let context = format!("line {line}: | {op_name}()");
            let target = self.current_target.as_deref().unwrap_or("result");
            if let Err(err) = self.scene.accept_boolean_nudges(&context, target, &events) {
                return Err(self.map_scene_err(&context, err));
            }
        }
        Ok(res)
    }

    fn apply_boolean_op_certified(
        &mut self,
        mesh: Arc<PolyMesh>,
        known_certs: Option<(bool, bool)>,
        op_name: &str,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        line: usize,
    ) -> Result<(PolyMesh, (bool, bool)), String> {
        let ctx = format!("line {line}: | {op_name}()");
        if let Some(allowed) = allowed_pipe_kwargs(op_name) {
            check_allowed_kwargs(&kw, allowed, &ctx)?;
        }
        check_positional_count(pos.len(), max_pipe_positional(op_name), allowed_pipe_kwargs(op_name), &ctx)?;
        let op_id = self.scene.next_op();
        let kind = match op_name {
            "add" | "union" => BoolOp::Union,
            "intersect" => BoolOp::Intersect,
            _ => BoolOp::Difference,
        };
        let operand = pos.first().or_else(|| kw.get("other")).ok_or(format!("{ctx}: missing operand"))?;
        // A list operand stands for its union: add/cut take every mesh as a tool;
        // intersect keeps what lies inside any of them.
        let mut others: Vec<PolyMesh> = match operand {
            Val::List(items) => mesh_list(items.clone(), &ctx)?,
            v => vec![v.as_mesh(&ctx)?],
        };
        // A tool with only the default material is unpainted: its walls take the part's colour,
        // as a tool with no palette does. A painted tool keeps its own (#229).
        for tool in &mut others {
            if tool.materials.len() == 1 && tool.materials[0] == sculta_core::Material::default() {
                tool.materials.clear();
            }
        }
        if kind == BoolOp::Intersect && others.len() > 1 {
            let first = others.remove(0);
            let (u, _) = sculta_core::boolean::boolean_batch_owned_certified(
                first,
                None,
                &others,
                BoolOp::Union,
                None,
                op_id,
            )
            .map_err(|e| format!("{ctx}: {e}"))?;
            others = vec![u];
        }
        let placements = if let Some(at) = kw.get("at") {
            let pts = at.as_vec3_list(&ctx)?;
            // Lists of tools are nonempty. Each placement uses every tool in the batch.
            let max_points = MAX_BATCH_POINTS / others.len();
            if pts.len() > max_points {
                let count = if others.len() == 1 {
                    format!("at=[...] count {}", pts.len())
                } else {
                    format!("{} tools x {} placements", others.len(), pts.len())
                };
                return Err(format!(
                    "{ctx}: {count} exceeds limit ({MAX_BATCH_POINTS}). \
                     Split into batches of {max_points} or fewer placements, one call each"
                ));
            }
            pts
        } else {
            vec![Vec3::ZERO]
        };
        if kind == BoolOp::Difference && !kw.contains_key("k") && (kw.contains_key("voxel_size") || kw.contains_key("voxel")) {
            return Err(format!("{ctx}: voxel_size= sets the grid of a soft cut, so it needs k= (a hard cut has no grid)"));
        }
        if kind == BoolOp::Difference && kw.contains_key("k") {
            // `cut(b, k=)`: a smooth subtraction. Every placed tool is one cutter (their union), so
            // one field pass covers all of them. Unpainted tools take the part's first colour.
            let k = kw["k"].as_num(&ctx)?;
            if !k.is_finite() || k <= 0.0 {
                return Err(format!("{ctx}: k must be > 0 (got {k}); leave k out for a hard cut"));
            }
            let wall = mesh.materials.first().cloned();
            let mut inputs = vec![Arc::unwrap_or_clone(mesh)];
            for &p in &placements {
                for o in &others {
                    let mut tool = o.clone();
                    if p.len_sq() > 1e-12 {
                        tool.translate(p);
                    }
                    if tool.materials.is_empty() {
                        tool.materials = wall.iter().cloned().collect();
                    }
                    inputs.push(tool);
                }
            }
            let voxel = num_kw(&kw, &["voxel_size", "voxel"], &ctx)?.unwrap_or(0.0);
            let lifted = self.scene.max_faces_per_part == 0 || self.scene.max_faces_per_part > 200_000;
            let max_nodes = if lifted { sculta_core::sdf::MAX_NODES_LARGE } else { sculta_core::sdf::MAX_NODES };
            let (out, report) =
                sculta_core::sdf::soft_cut(&inputs, k, voxel, max_nodes, op_id).map_err(|e| format!("{ctx}: {e}"))?;
            if report.coarsened {
                self.scene.push_warning(format!(
                    "{ctx}: the grid needed too many cells; used voxel {:.4} ({} nodes)",
                    report.voxel, report.nodes
                ));
            }
            if report.lost > 0.02 {
                self.scene.push_warning(format!(
                    "{ctx}: {:.0}% of the surface is thinner than the voxels ({:.4}) and is missing or has holes; use a smaller voxel_size or thicker pieces",
                    (report.lost * 100.0).max(1.0),
                    report.voxel
                ));
            }
            return Ok((out, (false, false)));
        }
        if placements.len() * others.len() > 1 {
            let tools: Vec<PolyMesh> = placements
                .iter()
                .flat_map(|&p| {
                    others.iter().map(move |o| {
                        let mut inst = o.clone();
                        if p.len_sq() > 1e-12 {
                            inst.translate(p);
                        }
                        inst
                    })
                })
                .collect();
            match Arc::try_unwrap(mesh) {
                Ok(owned) => sculta_core::boolean::boolean_batch_owned_certified(
                    owned,
                    known_certs,
                    &tools,
                    kind,
                    None,
                    op_id,
                )
                .map_err(|e| format!("{ctx}: {e}")),
                Err(shared) => sculta_core::boolean::boolean_batch_certified(
                    &shared,
                    known_certs,
                    &tools,
                    kind,
                    None,
                    op_id,
                )
                .map_err(|e| format!("{ctx}: {e}")),
            }
        } else if let (Some(&p), Some(o)) = (placements.first(), others.pop()) {
            let mut inst = o;
            if p.len_sq() > 1e-12 {
                inst.translate(p);
            }
            match Arc::try_unwrap(mesh) {
                Ok(owned) => sculta_core::boolean::boolean_op_owned_certified(
                    owned,
                    known_certs,
                    &inst,
                    kind,
                    None,
                    op_id,
                )
                .map_err(|e| format!("{ctx}: {e}")),
                Err(shared) => sculta_core::boolean::boolean_op_certified(
                    &shared,
                    known_certs,
                    &inst,
                    kind,
                    None,
                    op_id,
                )
                .map_err(|e| format!("{ctx}: {e}")),
            }
        } else {
            let out = Arc::unwrap_or_clone(mesh);
            let certs = known_certs.unwrap_or((false, false));
            Ok((out, certs))
        }
    }

    fn apply_pipe_op_inner(
        &mut self,
        mut mesh: PolyMesh,
        op_name: &str,
        pos: Vec<Val>,
        kw: HashMap<String, Val>,
        line: usize,
    ) -> Result<PolyMesh, String> {
        let ctx = format!("line {line}: | {op_name}()");
        if let Some(allowed) = allowed_pipe_kwargs(op_name) {
            check_allowed_kwargs(&kw, allowed, &ctx)?;
        }
        check_positional_count(
            pos.len(),
            max_pipe_positional(op_name),
            allowed_pipe_kwargs(op_name),
            &ctx,
        )?;
        let op_id = self.scene.next_op();
        match op_name {
            "bevel" => {
                let sel_s = kw
                    .get("edges")
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing edges selector"))?
                    .as_str(&ctx)?;
                let sel = EdgeSelector::parse_simple(sel_s).map_err(|e| format!("{ctx}: {e}"))?;
                let w = kw
                    .get("w")
                    .or_else(|| kw.get("width"))
                    .or_else(|| kw.get("r"))
                    .or_else(|| kw.get("radius"))
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing width"))?
                    .as_num(&ctx)?;
                let segs = whole_count(
                    kw.get("segs")
                        .or_else(|| kw.get("segments"))
                        .or_else(|| pos.get(2))
                        .map(|v| v.as_num(&ctx))
                        .transpose()?
                        .unwrap_or(1.0),
                    &ctx,
                )?;
                let (out, warn) =
                    sculta_core::ops::bevel_edges_with_warning(&mesh, &sel, w, segs, op_id)
                        .map_err(|e| format!("{ctx}: {e}"))?;
                if let Some(msg) = warn {
                    let loc = match self.current_target.as_deref() {
                        Some(part) => format!("line {line} ('{part}'): {msg}"),
                        None => format!("line {line}: {msg}"),
                    };
                    self.scene.push_warning(loc);
                }
                Ok(out)
            }
            "shell" => {
                let t = kw
                    .get("t")
                    .or_else(|| kw.get("thickness"))
                    .or_else(|| kw.get("wall"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing thickness"))?
                    .as_num(&ctx)?;
                let open_top = kw
                    .get("open_top")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(true);
                sculta_core::ops::shell_solid(&mesh, t, open_top, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "extrude" => {
                let sel_s = kw
                    .get("faces")
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing faces selector"))?
                    .as_str(&ctx)?;
                let sel = FaceSelector::parse_simple(sel_s).map_err(|e| format!("{ctx}: {e}"))?;
                let dist = kw
                    .get("dist")
                    .or_else(|| kw.get("d"))
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing dist"))?
                    .as_num(&ctx)?;
                let out = match kw.get("along").map(|v| v.as_str(&ctx)).transpose()? {
                    None => sculta_core::ops::extrude_faces(&mesh, &sel, dist, None, op_id),
                    Some("normals") => {
                        sculta_core::ops::extrude_faces_along_normals(&mesh, &sel, dist, op_id)
                    }
                    Some(other) => return Err(format!("{ctx}: along must be normals (got '{other}')")),
                };
                out.map_err(|e| format!("{ctx}: {e}"))
            }
            "inset" => {
                let sel_s = kw
                    .get("faces")
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing faces selector"))?
                    .as_str(&ctx)?;
                let sel = FaceSelector::parse_simple(sel_s).map_err(|e| format!("{ctx}: {e}"))?;
                let amt = kw
                    .get("amt")
                    .or_else(|| kw.get("amount"))
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing amount"))?
                    .as_num(&ctx)?;
                let depth = kw
                    .get("depth")
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                sculta_core::ops::inset_faces(&mesh, &sel, amt, depth, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "subsurf" | "subdiv" => {
                let lv = kw
                    .get("levels")
                    .or_else(|| kw.get("level"))
                    .or_else(|| kw.get("n"))
                    .or_else(|| pos.first())
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(1.0);
                let lv = whole_count(lv, &ctx)?;
                warn_if_clamped(self.scene, "subsurf", "levels", lv, 0, 4);
                let crease_deg = if let Some(cv) = kw.get("crease").or_else(|| pos.get(1)) {
                    match cv {
                        Val::Bool(true) => Some(55.0),
                        Val::Bool(false) => None,
                        Val::Num(deg) if deg.is_finite() && *deg > 0.0 => Some(*deg),
                        Val::Num(deg) if deg.is_finite() && *deg <= 0.0 => None,
                        _ => {
                            return Err(format!(
                                "{ctx}: invalid crease value (expected bool or finite angle in degrees)"
                            ))
                        }
                    }
                } else {
                    None
                };
                let eff_lv = lv.min(4);
                if self.scene.max_faces_per_part > 0 && eff_lv > 0 {
                    let corners: usize = mesh.faces.iter().map(|f| f.verts.len()).sum();
                    let est_faces =
                        corners.saturating_mul(4usize.saturating_pow((eff_lv - 1) as u32));
                    if est_faces > self.scene.max_faces_per_part {
                        return Err(format!(
                            "{ctx}: subsurf({lv}) would produce ~{est_faces} faces, exceeding max_faces_per_part ({})",
                            self.scene.max_faces_per_part
                        ));
                    }
                }
                Ok(sculta_core::ops::subsurf_catmull_clark_creased(
                    &mesh, lv, crease_deg, op_id,
                ))
            }
            "move" | "translate" => {
                let v = if pos.len() == 1 {
                    pos[0].as_vec3(&ctx)?
                } else {
                    Vec3::new(
                        pos.first()
                            .map(|v| v.as_num(&ctx))
                            .transpose()?
                            .unwrap_or(0.0),
                        pos.get(1)
                            .map(|v| v.as_num(&ctx))
                            .transpose()?
                            .unwrap_or(0.0),
                        pos.get(2)
                            .map(|v| v.as_num(&ctx))
                            .transpose()?
                            .unwrap_or(0.0),
                    )
                };
                mesh.translate(v);
                Ok(mesh)
            }
            "rot" | "rotate" => {
                let rx = pos
                    .first()
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                let ry = pos
                    .get(1)
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                let rz = pos
                    .get(2)
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                mesh.rotate_deg(rx, ry, rz);
                Ok(mesh)
            }
            "scale" => {
                let sx = pos
                    .first()
                    .ok_or(format!("{ctx}: missing scale"))?
                    .as_num(&ctx)?;
                let sy = pos
                    .get(1)
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(sx);
                let sz = pos
                    .get(2)
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(sy);
                if !sx.is_finite()
                    || !sy.is_finite()
                    || !sz.is_finite()
                    || sx.abs() <= 1e-9
                    || sy.abs() <= 1e-9
                    || sz.abs() <= 1e-9
                {
                    return Err(format!(
                        "{ctx}: scale requires non-zero finite axes (sx={sx}, sy={sy}, sz={sz})"
                    ));
                }
                mesh.scale(Vec3::new(sx, sy, sz));
                Ok(mesh)
            }
            "align_z0" => {
                let z = pos
                    .first()
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                let bb = mesh.aabb();
                if bb.is_valid() {
                    mesh.translate(Vec3::new(0.0, 0.0, z - bb.min.z));
                }
                Ok(mesh)
            }
            "align" => {
                let ax = kw
                    .get("axis")
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing axis"))?
                    .as_str(&ctx)?
                    .chars()
                    .next()
                    .ok_or_else(|| format!("{ctx}: invalid axis '' (use x, y, z)"))?;
                let mode = kw
                    .get("mode")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_str(&ctx))
                    .transpose()?
                    .unwrap_or("min");
                let val = kw
                    .get("val")
                    .or_else(|| kw.get("to"))
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                sculta_core::spatial::align_mesh(&mut mesh, ax, mode, val)
                    .map_err(|e| format!("{ctx}: {e}"))?;
                Ok(mesh)
            }
            "on" | "place_on" => {
                let base = pos
                    .first()
                    .or_else(|| kw.get("base"))
                    .ok_or(format!("{ctx}: missing base part"))?
                    .as_mesh(&ctx)?;
                let gap = kw
                    .get("gap")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                sculta_core::spatial::place_on_mesh(&mut mesh, &base, gap);
                Ok(mesh)
            }
            "mat" | "material" => {
                let mname = kw
                    .get("name")
                    .or_else(|| pos.first())
                    .map(|v| v.as_str(&ctx))
                    .transpose()?
                    .unwrap_or("mat")
                    .to_string();
                let mut rgba = if let Some(cv) = kw.get("color").or_else(|| pos.get(1)) {
                    cv.as_rgba(&ctx)?
                } else {
                    [0.78, 0.80, 0.84, 1.0]
                };
                let metallic = kw
                    .get("metallic")
                    .or_else(|| kw.get("m"))
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0) as f32;
                let roughness = kw
                    .get("roughness")
                    .or_else(|| kw.get("r"))
                    .or_else(|| pos.get(3))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.5) as f32;
                if let Some(av) = kw
                    .get("alpha")
                    .or_else(|| kw.get("opacity"))
                    .or_else(|| kw.get("a"))
                    .or_else(|| pos.get(4))
                {
                    rgba[3] = av.as_num(&ctx)? as f32;
                }
                if rgba.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    self.scene.push_warning(format!(
                        "{ctx}: colour/alpha {rgba:?} outside 0..1 is clamped; colour channels are 0..1, divide 0-255 values by 255"
                    ));
                }
                rgba = [
                    rgba[0].clamp(0.0, 1.0),
                    rgba[1].clamp(0.0, 1.0),
                    rgba[2].clamp(0.0, 1.0),
                    rgba[3].clamp(0.0, 1.0),
                ];
                for (label, v) in [("metallic", metallic), ("roughness", roughness)] {
                    if !(0.0..=1.0).contains(&v) {
                        self.scene
                            .push_warning(format!("{ctx}: {label}={v} outside 0..1 is clamped"));
                    }
                }
                let emissive =if let Some(ev) = kw.get("emissive") {
                    let v = ev.as_vec3(&ctx)?;
                    [
                        (v.x as f32).clamp(0.0, 1.0),
                        (v.y as f32).clamp(0.0, 1.0),
                        (v.z as f32).clamp(0.0, 1.0),
                    ]
                } else {
                    [0.0, 0.0, 0.0]
                };
                let emissive_strength = kw
                    .get("emissive_strength")
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(1.0) as f32;
                let transmission = kw
                    .get("transmission")
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0) as f32;
                let ior = kw
                    .get("ior")
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(1.5) as f32;
                let double_sided = kw
                    .get("double_sided")
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                let tag_filter = kw
                    .get("faces")
                    .or_else(|| kw.get("tag"))
                    .map(|v| v.as_str(&ctx))
                    .transpose()?;
                let mut mat = sculta_core::Material {
                    name: mname,
                    color: rgba,
                    metallic: metallic.clamp(0.0, 1.0),
                    roughness: roughness.clamp(0.0, 1.0),
                    emissive,
                    emissive_strength: emissive_strength.max(0.0),
                    transmission: transmission.clamp(0.0, 1.0),
                    ior: ior.clamp(1.0, 3.0),
                    double_sided,
                    ..Default::default()
                };
                self.texture_mat(&mut mat, &pos, &kw, &ctx)?;
                let name_only = (pos.len() == 1 || (pos.is_empty() && kw.contains_key("name")))
                    && kw
                        .keys()
                        .all(|k| matches!(k.as_str(), "name" | "faces" | "tag" | "at" | "radius" | "mirror"));
                // With a style, a bare name is a colour of its palette.
                let of_palette = self.scene.style.as_ref().filter(|_| name_only).and_then(|s| s.material(&mat.name));
                if let Some(m) = of_palette {
                    mat = m;
                } else if name_only {
                    self.name_only_mats
                        .entry(mat.name.clone())
                        .or_insert_with(|| NameOnlyMaterial {
                            line,
                            material: mat.clone(),
                            used: false,
                            other_owner: None,
                        });
                }
                // A selector that picks no face paints nothing: say so (#228).
                if let Some(sel) = tag_filter {
                    let picked = match FaceSelector::parse_simple(sel) {
                        Ok(f) => !f.select(&mesh).is_empty(),
                        Err(_) => mesh.faces.iter().any(|f| f.has_tag(sel)),
                    };
                    if !picked {
                        let part = match self.current_target.as_deref() {
                            Some(part) => format!(" on part '{part}'"),
                            None => String::new(),
                        };
                        self.scene.push_warning(format!(
                            "{ctx}{part}: mat(\"{}\") with faces=\"{sel}\" matches no face, so nothing is painted",
                            mat.name
                        ));
                    }
                }
                // mat("black", at=[...], radius=): a brush that recolours whole faces.
                if let Some(brush) = Self::color_brush(&kw, &ctx)? {
                    let within = tag_filter.map(FaceSelector::parse_simple).transpose().map_err(|e| format!("{ctx}: {e}"))?;
                    let name = mat.name.clone();
                    let n = sculta_core::ops::paint_material(&mut mesh, mat, &brush, within.as_ref()).map_err(|e| format!("{ctx}: {e}"))?;
                    if n == 0 {
                        self.scene.push_warning(format!("{ctx}: the mat(\"{name}\") brush reaches the middle of no face, so nothing is painted; check at= and radius="));
                    }
                    sculta_core::uv_place::fill_tiled_uvs(&mut mesh);
                    return Ok(mesh);
                }
                // `tile=` asks for this size, whatever UVs the faces had.
                let retiled = kw.contains_key("tile").then(|| mat.clone());
                mesh.assign_material(mat, tag_filter);
                if let Some(id) = retiled.and_then(|mat| mesh.materials.iter().position(|m| *m == mat)) {
                    for f in mesh.faces.iter_mut().filter(|f| usize::from(f.mat_id) == id) {
                        f.uvs.clear();
                    }
                }
                sculta_core::uv_place::fill_tiled_uvs(&mut mesh);
                Ok(mesh)
            }
            "color" => {
                let mut rgba = if pos.len() == 1 {
                    pos[0].as_rgba(&ctx)?
                } else {
                    let r = pos
                        .first()
                        .ok_or(format!("{ctx}: missing r"))?
                        .as_num(&ctx)? as f32;
                    let g = pos
                        .get(1)
                        .ok_or(format!("{ctx}: missing g"))?
                        .as_num(&ctx)? as f32;
                    let b = pos
                        .get(2)
                        .ok_or(format!("{ctx}: missing b"))?
                        .as_num(&ctx)? as f32;
                    let a = pos
                        .get(3)
                        .map(|v| v.as_num(&ctx))
                        .transpose()?
                        .unwrap_or(1.0) as f32;
                    [r, g, b, a]
                };
                if let Some(av) = kw
                    .get("alpha")
                    .or_else(|| kw.get("opacity"))
                    .or_else(|| kw.get("a"))
                {
                    rgba[3] = av.as_num(&ctx)? as f32;
                }
                if rgba.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    self.scene.push_warning(format!(
                        "{ctx}: colour/alpha {rgba:?} outside 0..1 is clamped; colour channels are 0..1, divide 0-255 values by 255"
                    ));
                }
                rgba = [
                    rgba[0].clamp(0.0, 1.0),
                    rgba[1].clamp(0.0, 1.0),
                    rgba[2].clamp(0.0, 1.0),
                    rgba[3].clamp(0.0, 1.0),
                ];
                let tag_filter = kw
                    .get("faces")
                    .or_else(|| kw.get("tag"))
                    .map(|v| v.as_str(&ctx))
                    .transpose()?;
                let name = if rgba[3] < 1.0 - 1e-4 {
                    format!(
                        "rgba_{:.2}_{:.2}_{:.2}_{:.2}",
                        rgba[0], rgba[1], rgba[2], rgba[3]
                    )
                } else {
                    format!("rgb_{:.2}_{:.2}_{:.2}", rgba[0], rgba[1], rgba[2])
                };
                let mat = sculta_core::Material {
                    name,
                    color: rgba,
                    metallic: 0.0,
                    roughness: 0.5,
                    ..Default::default()
                };
                mesh.assign_material(mat, tag_filter);
                Ok(mesh)
            }
            "mirror" => {
                let ax = pos
                    .first()
                    .or_else(|| kw.get("axis"))
                    .ok_or(format!("{ctx}: missing axis"))?
                    .as_str(&ctx)?
                    .chars()
                    .next()
                    .ok_or_else(|| format!("{ctx}: invalid axis '' (use x, y, z)"))?;
                let u = kw
                    .get("union")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(true);
                sculta_core::ops::mirror_mesh(&mesh, ax, u, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "pattern_linear" | "array" => {
                let cnt = whole_count(
                    kw.get("count")
                        .or_else(|| kw.get("n"))
                        .or_else(|| pos.first())
                        .ok_or(format!("{ctx}: missing count"))?
                        .as_num(&ctx)?,
                    &ctx,
                )?;
                let step = kw
                    .get("step")
                    .or_else(|| pos.get(1))
                    .ok_or(format!("{ctx}: missing step (dx,dy,dz)"))?
                    .as_vec3(&ctx)?;
                let u = kw
                    .get("union")
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(true);
                sculta_core::ops::array_linear_bounded(
                    &mesh,
                    cnt,
                    step,
                    u,
                    self.scene.max_faces_per_part,
                    op_id,
                )
                .map_err(|e| format!("{ctx}: {e}"))
            }
            "pattern_radial" | "radial" => {
                let cnt = whole_count(
                    kw.get("count")
                        .or_else(|| kw.get("n"))
                        .or_else(|| pos.first())
                        .ok_or(format!("{ctx}: missing count"))?
                        .as_num(&ctx)?,
                    &ctx,
                )?;
                let (pos_r, pos_u) = match pos.get(1) {
                    Some(Val::Bool(_)) => (None, pos.get(1)),
                    Some(_) => (pos.get(1), pos.get(2)),
                    None => (None, None),
                };
                let radius = kw
                    .get("r")
                    .or_else(|| kw.get("radius"))
                    .or(pos_r)
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                let axis = axis_letter(kw.get("axis"), &ctx)?;
                let u = kw
                    .get("union")
                    .or(pos_u)
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(true);
                sculta_core::ops::array_radial_ex_bounded(
                    &mesh,
                    cnt,
                    radius,
                    axis,
                    u,
                    self.scene.max_faces_per_part,
                    op_id,
                )
                .map_err(|e| format!("{ctx}: {e}"))
            }
            "layer" => {
                self.layer_op(&mut mesh, &pos, &kw, &ctx)?;
                Ok(mesh)
            }
            "decal" | "lettering" | "line" => {
                self.mark_op(&mut mesh, op_name, &pos, &kw, &ctx)?;
                Ok(mesh)
            }
            "mask" => {
                mask_op(&mut mesh, &pos, &kw, &ctx)?;
                Ok(mesh)
            }
            "flatten" | "raise" | "dig" | "ground_color" => {
                ground_op(op_name, &mesh, &pos, &kw, self.scene.unit.meters_per_unit(), &ctx)
            }
            "hull" => sculta_core::hull::convex_hull(&mesh, op_id)
                .map_err(|e| format!("{ctx}: {e}")),
            "decimate" | "lod" => {
                let ratio = kw
                    .get("ratio")
                    .or_else(|| pos.first())
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.5);
                let target_faces = kw
                    .get("faces")
                    .or_else(|| kw.get("target_faces"))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .map(|x| x.max(4.0) as usize);
                // borders=true keeps the lines between materials (hair, a boot top) clean.
                let borders = kw.get("borders").map(|v| v.as_bool(&ctx)).transpose()?.unwrap_or(false);
                sculta_core::ops::decimate_mesh_ex(&mesh, ratio, target_faces, borders, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "smooth" => {
                let angle = kw
                    .get("angle")
                    .or_else(|| pos.first())
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(35.0);
                let weighted = kw
                    .get("weighted")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(true);
                mesh.smooth_angle_deg = Some(angle.clamp(0.0, 180.0));
                mesh.weighted_normals = weighted;
                Ok(mesh)
            }
            "settle" => crate::kit_ops::settle(&mut mesh, &pos, &kw, &ctx).map(|()| mesh),
            "flat" => {
                mesh.smooth_angle_deg = None;
                mesh.weighted_normals = false;
                Ok(mesh)
            }
            "pivot" => {
                let v = kw
                    .get("at")
                    .or_else(|| kw.get("mode"))
                    .or_else(|| pos.first())
                    .ok_or(format!(
                        "{ctx}: missing pivot (\"origin\", \"center\", \"base\" or (x, y, z))"
                    ))?;
                mesh.pivot = Some(v.as_pivot(&ctx)?);
                Ok(mesh)
            }
            "solidify" => {
                let t = kw
                    .get("t")
                    .or_else(|| kw.get("thickness"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing thickness"))?
                    .as_num(&ctx)?;
                let offset = kw
                    .get("offset")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(-1.0);
                let open_top = kw
                    .get("open_top")
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                sculta_core::deform::solidify_mesh(&mesh, t, offset, open_top, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "wrap" => {
                let segs = whole_count(kw.get("segs").map_or(Ok(96.0), |v| v.as_num(&ctx))?, &ctx)?;
                warn_if_clamped(self.scene, "wrap", "segs", segs, 8, 720);
                let profile = match (kw.get("profile"), kw.get("r").or_else(|| pos.first())) {
                    (Some(p), None) => p.as_vec2_list(&ctx)?,
                    (None, Some(r)) => {
                        let r = r.as_num(&ctx)?;
                        vec![(r, 0.0), (r, 1.0)]
                    }
                    _ => return Err(format!("{ctx}: wrap needs r= for a cylinder or profile=[(r, z), ...] for a turned shape")),
                };
                sculta_core::deform::wrap_mesh(&mesh, &profile, segs, op_id).map_err(|e| format!("{ctx}: {e}"))
            }
            "deform" => {
                let mode = kw
                    .get("mode")
                    .or_else(|| pos.first())
                    .ok_or(format!(
                        "{ctx}: missing deform mode (bend|twist|taper|curve|lattice|noise)"
                    ))?
                    .as_str(&ctx)?;
                // The parameter each positional argument fills, as the arms below read them: the 3rd is
                // the angle for bend and twist and the factor for taper. Any other mode is left unchecked
                // so that deform_simple reports it as unknown.
                let slots: Option<&[&str]> = match mode.to_lowercase().as_str() {
                    "curve" => Some(&["mode", "path", "axis"]),
                    "lattice" => Some(&["mode", "corners"]),
                    "noise" => Some(&["mode", "amount", "scale"]),
                    "bend" | "twist" => Some(&["mode", "axis", "angle"]),
                    "taper" => Some(&["mode", "axis", "factor"]),
                    _ => None,
                };
                if let Some(slots) = slots {
                    check_positional_slots(pos.len(), slots, &kw, &ctx)?;
                }
                match mode.to_lowercase().as_str() {
                    "curve" => {
                        let path = kw
                            .get("path")
                            .or_else(|| pos.get(1))
                            .ok_or(format!("{ctx}: deform('curve') missing path=[(x,y,z),...]"))?
                            .as_vec3_list(&ctx)?;
                        let axis = axis_letter(kw.get("axis").or_else(|| pos.get(2)), &ctx)?;
                        sculta_core::deform::deform_curve(&mesh, &path, axis, op_id)
                            .map_err(|e| format!("{ctx}: {e}"))
                    }
                    "noise" => {
                        let num = |key: &str, i: usize, default: f64| -> Result<f64, String> {
                            kw.get(key).or_else(|| pos.get(i)).map(|v| v.as_num(&ctx)).transpose().map(|v| v.unwrap_or(default))
                        };
                        let amount = num("amount", 1, 0.2)?;
                        let scale = num("scale", 2, 1.0)?;
                        let octaves = whole_count(num("octaves", usize::MAX, 4.0)?, &ctx)? as u32;
                        let seed = whole_count(num("seed", usize::MAX, 0.0)?, &ctx)? as u32;
                        sculta_core::deform::deform_noise(&mesh, amount, scale, octaves, seed, op_id)
                            .map_err(|e| format!("{ctx}: {e}"))
                    }
                    "lattice" => {
                        let pts = kw
                            .get("corners")
                            .or_else(|| pos.get(1))
                            .ok_or(format!("{ctx}: deform('lattice') missing 8 corner points"))?
                            .as_vec3_list(&ctx)?;
                        let corners: [Vec3; 8] = pts.try_into().map_err(|pts: Vec<Vec3>| {
                            format!(
                                "{ctx}: deform('lattice') requires exactly 8 corner points, got {}",
                                pts.len()
                            )
                        })?;
                        sculta_core::deform::deform_lattice(&mesh, &corners, op_id)
                            .map_err(|e| format!("{ctx}: {e}"))
                    }
                    _ => {
                        let axis = axis_letter(kw.get("axis").or_else(|| pos.get(1)), &ctx)?;
                        let angle = kw
                            .get("angle")
                            .or_else(|| pos.get(2))
                            .map(|v| v.as_num(&ctx))
                            .transpose()?
                            .unwrap_or(45.0);
                        let factor = kw
                            .get("factor")
                            .or_else(|| pos.get(2))
                            .map(|v| v.as_num(&ctx))
                            .transpose()?
                            .unwrap_or(0.5);
                        let subdivs = whole_count(
                            kw.get("subdivs")
                                .map(|v| v.as_num(&ctx))
                                .transpose()?
                                .unwrap_or(0.0),
                            &ctx,
                        )?;
                        sculta_core::deform::deform_simple(
                            &mesh, mode, axis, angle, factor, subdivs, op_id,
                        )
                        .map_err(|e| format!("{ctx}: {e}"))
                    }
                }
            }
            "unwrap" | "uv" => {
                let angle = kw
                    .get("angle")
                    .or_else(|| pos.first())
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(45.0);
                let margin = kw
                    .get("margin")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.01) as f32;
                let stats = if kw.contains_key("seams") || kw.contains_key("islands") {
                    // Which side of each seam plane, and which island, a face belongs to.
                    let mut groups = vec![0u64; mesh.faces.len()];
                    let mut paths = Vec::new();
                    if let Some(v) = kw.get("seams") {
                        let shape = || format!("{ctx}: seams is a list of planes (x, y, z, nx, ny, nz), up to 32, edge paths [(x, y, z), ...] and edge selectors \"sharp:40\"");
                        let Val::List(items) = v else { return Err(shape()) };
                        let mut bit = 0;
                        for item in items {
                            // A string picks edges by name: "sharp:40", "top_rim", "between(top,sides)".
                            if let Val::Str(selector) | Val::BareAxis(selector) = item {
                                paths.push(sculta_core::uv::seam_selector_edges(&mesh, selector).map_err(|e| format!("{ctx}: {e}"))?);
                                continue;
                            }
                            let Val::List(numbers) = item else { return Err(shape()) };
                            // A list of points is a path over edges; a list of numbers is a plane.
                            if matches!(numbers.first(), Some(Val::List(_))) {
                                let points = item.as_vec3_list(&ctx)?;
                                paths.push(sculta_core::uv::seam_path_edges(&mesh, &points).map_err(|e| format!("{ctx}: {e}"))?);
                                continue;
                            }
                            if bit == 32 {
                                return Err(shape());
                            }
                            let n: Vec<f64> = numbers.iter().map(|x| x.as_num(&ctx)).collect::<Result<_, _>>()?;
                            let [x, y, z, nx, ny, nz] = n[..] else { return Err(shape()) };
                            let (point, across) = (Vec3::new(x, y, z), Vec3::new(nx, ny, nz));
                            let mut beyond = 0;
                            for (fi, group) in groups.iter_mut().enumerate() {
                                if (mesh.face_centroid(fi) - point).dot(across) > 0.0 {
                                    *group |= 1 << bit;
                                    beyond += 1;
                                }
                            }
                            if beyond == 0 || beyond == mesh.faces.len() {
                                self.scene.push_warning(format!(
                                    "{ctx}: seam plane ({x}, {y}, {z}, {nx}, {ny}, {nz}) has every face on one side, so it cuts nothing"
                                ));
                            }
                            bit += 1;
                        }
                    }
                    if let Some(v) = kw.get("islands") {
                        let Val::List(items) = v else {
                            return Err(format!("{ctx}: islands is a list of face selectors"));
                        };
                        // The first selector that takes a face wins.
                        for (i, item) in items.iter().enumerate().rev() {
                            let selector = item.as_str(&ctx)?;
                            let faces = FaceSelector::parse_simple(selector)
                                .map_err(|e| format!("{ctx}: {e}"))?
                                .select(&mesh);
                            if faces.is_empty() {
                                return Err(format!("{ctx}: island '{selector}' selects nothing"));
                            }
                            for f in faces {
                                groups[f] = (groups[f] & 0xFFFF_FFFF) | ((i as u64 + 1) << 32);
                            }
                        }
                    }
                    let cut = kw.contains_key("angle") || !pos.is_empty();
                    sculta_core::uv::unwrap_seams_along(&mut mesh, &groups, cut.then_some(angle), margin, &paths).map(
                        |(stats, added)| {
                            if stats.inverted_tris > 0 && !paths.is_empty() {
                                self.scene.push_warning(format!(
                                    "{ctx}: {} UV triangle(s) are still flipped along these seams; add or lengthen a seam path",
                                    stats.inverted_tris
                                ));
                            }
                            if added > 0 && !paths.is_empty() {
                                self.scene.push_warning(format!(
                                    "{ctx}: a chart could not be flattened along these seams without folding, so {added} more cut(s) were made; add or lengthen a seam path"
                                ));
                            }
                            stats
                        },
                    )
                } else {
                    sculta_core::uv::unwrap_lscm(&mut mesh, angle, margin)
                }
                .map_err(|e| format!("{ctx}: {e}"))?;
                self.scene.push_note(format!(
                    "uv: charts={} util={:.1}% stretch={:.3} inv={}",
                    stats.charts,
                    stats.utilization * 100.0,
                    stats.mean_stretch,
                    stats.inverted_tris
                ));
                Ok(mesh)
            }
            "retopo" => {
                let mut opts = sculta_core::retopo::RetopoOptions::default();
                if let Some(v) = kw.get("faces").or_else(|| pos.first()) {
                    opts.faces = whole_count(v.as_num(&ctx)?, &ctx)?;
                }
                if let Some(v) = kw.get("iterations") {
                    opts.iterations = whole_count(v.as_num(&ctx)?, &ctx)?;
                }
                if let Some(v) = kw.get("crease") {
                    opts.crease_deg = v.as_num(&ctx)?;
                }
                if let Some(v) = kw.get("quads") {
                    opts.quads = v.as_bool(&ctx)?;
                }
                if let Some(v) = kw.get("denoise") {
                    opts.denoise = whole_count(v.as_num(&ctx)?, &ctx)?;
                }
                if let Some(v) = kw.get("fill_holes") {
                    opts.fill_holes = whole_count(v.as_num(&ctx)?, &ctx)?;
                }
                if let Some(v) = kw.get("min_shell") {
                    opts.min_shell = v.as_num(&ctx)?;
                }
                if let Some(v) = kw.get("loops") {
                    let shape = || format!("{ctx}: loops is a list of (x, y, z, nx, ny, nz): a point on the loop and the direction through it");
                    let Val::List(items) = v else { return Err(shape()) };
                    for item in items {
                        let Val::List(numbers) = item else { return Err(shape()) };
                        let n: Vec<f64> = numbers.iter().map(|x| x.as_num(&ctx)).collect::<Result<_, _>>()?;
                        let [x, y, z, nx, ny, nz] = n[..] else { return Err(shape()) };
                        opts.loops.push((Vec3::new(x, y, z), Vec3::new(nx, ny, nz)));
                    }
                }
                if let Some(v) = kw.get("detail") {
                    let shape = || format!("{ctx}: detail is a list of (x, y, z, radius, scale): a sphere's centre, its radius and the edge scale inside it");
                    let Val::List(items) = v else { return Err(shape()) };
                    for item in items {
                        let Val::List(numbers) = item else { return Err(shape()) };
                        let n: Vec<f64> = numbers.iter().map(|x| x.as_num(&ctx)).collect::<Result<_, _>>()?;
                        let [x, y, z, radius, scale] = n[..] else { return Err(shape()) };
                        opts.detail.push((Vec3::new(x, y, z), radius, scale));
                    }
                }
                let (out, report) = sculta_core::retopo::retopo(&mesh, &opts).map_err(|e| format!("{ctx}: {e}"))?;
                self.scene.push_note(format!(
                    "retopo: {} -> {} triangles ({} quads), deviation max={:.4} mean={:.5}",
                    report.source_triangles,
                    report.triangles,
                    report.quads,
                    report.max_deviation,
                    report.mean_deviation
                ));
                if opts.denoise > 0 || opts.fill_holes > 0 || opts.min_shell > 0.0 {
                    self.scene.push_note(format!(
                        "retopo: {} stray shell(s) dropped, {} hole(s) filled, denoise={}; deviation is from the cleaned surface",
                        report.cleaned.shells_dropped, report.cleaned.holes_filled, opts.denoise
                    ));
                }
                if report.triangles > opts.faces * 3 / 2 {
                    self.scene.push_warning(format!(
                        "{ctx}: {} triangles, well over faces={}: sharp edges, borders or material lines hold them. On a noisy scan try denoise=4, fill_holes=, min_shell= or a higher crease=",
                        report.triangles, opts.faces
                    ));
                }
                Ok(out)
            }
            "uv_project" => {
                use sculta_core::uv_place::{place_uvs, Placement, Projection};
                let mut place = Placement::default();
                let text = |key: &str| kw.get(key).map(|v| v.as_str(&ctx).map(|s| s.trim().to_ascii_lowercase())).transpose();
                if let Some(v) = kw.get("rect").or_else(|| pos.first()) {
                    let Val::List(items) = v else {
                        return Err(format!("{ctx}: rect is (u0, v0, u1, v1)"));
                    };
                    let values: Vec<f64> = items.iter().map(|x| x.as_num(&ctx)).collect::<Result<_, _>>()?;
                    place.rect = values.try_into().map_err(|_| format!("{ctx}: rect is (u0, v0, u1, v1)"))?;
                }
                place.projection = match text("project")?.as_deref() {
                    None | Some("planar") => Projection::Planar,
                    Some("box") => Projection::Box,
                    Some("cylinder") => Projection::Cylinder,
                    Some("sphere") => Projection::Sphere,
                    Some(other) => {
                        return Err(format!("{ctx}: project is planar, box, cylinder or sphere, not '{other}'"))
                    }
                };
                if let Some(v) = kw.get("origin") {
                    if place.projection != Projection::Sphere {
                        return Err(format!("{ctx}: origin= applies only to project=\"sphere\""));
                    }
                    place.origin = Some(v.as_vec3(&ctx)?);
                }
                if let Some(a) = text("axis")? {
                    place.axis = Some(match a.as_str() {
                        "x" | "+x" => Vec3::new(1.0, 0.0, 0.0),
                        "-x" => Vec3::new(-1.0, 0.0, 0.0),
                        "y" | "+y" => Vec3::new(0.0, 1.0, 0.0),
                        "-y" => Vec3::new(0.0, -1.0, 0.0),
                        "z" | "+z" => Vec3::new(0.0, 0.0, 1.0),
                        "-z" => Vec3::new(0.0, 0.0, -1.0),
                        other => return Err(format!("{ctx}: axis is x, -x, y, -y, z or -z, not '{other}'")),
                    });
                }
                if let Some(v) = kw.get("rotate") {
                    let degrees = v.as_num(&ctx)?;
                    if (degrees / 90.0).fract() != 0.0 {
                        return Err(format!("{ctx}: rotate is a multiple of 90"));
                    }
                    place.turns = (degrees / 90.0).rem_euclid(4.0) as u8;
                }
                if let Some(f) = text("flip")? {
                    if f.is_empty() || f.chars().any(|c| c != 'u' && c != 'v') {
                        return Err(format!("{ctx}: flip is 'u', 'v' or 'uv'"));
                    }
                    (place.flip_u, place.flip_v) = (f.contains('u'), f.contains('v'));
                }
                place.keep_aspect = match text("fit")?.as_deref() {
                    None | Some("stretch") => false,
                    Some("keep") => true,
                    Some(other) => return Err(format!("{ctx}: fit is stretch or keep, not '{other}'")),
                };
                let selector = match kw.get("faces").or_else(|| pos.get(1)) {
                    Some(v) => v.as_str(&ctx)?.to_string(),
                    None => "all".to_string(),
                };
                let faces = FaceSelector::parse_simple(&selector)
                    .map_err(|e| format!("{ctx}: {e}"))?
                    .select(&mesh);
                if faces.is_empty() {
                    return Err(format!("{ctx}: faces='{selector}' selects nothing"));
                }
                place_uvs(&mut mesh, &faces, &place).map_err(|e| format!("{ctx}: {e}"))?;
                Ok(mesh)
            }
            "tangents" => {
                let mode_s = kw
                    .get("mode")
                    .or_else(|| pos.first())
                    .map(|v| v.as_str(&ctx))
                    .transpose()?
                    .unwrap_or("mikk");
                match mode_s.trim().to_ascii_lowercase().as_str() {
                    "mikk" | "uv" | "auto" => {
                        if kw.contains_key("origin")
                            || kw.contains_key("at")
                            || kw.contains_key("axis")
                            || pos.len() > 1
                        {
                            return Err(format!(
                                "{ctx}: origin=/axis= apply only to tangents(\"radial\", origin=, axis=)"
                            ));
                        }
                        mesh.set_tangent_mode(Some(sculta_core::TangentMode::Mikk));
                    }
                    "radial" | "spun" | "aniso_radial" => {
                        let (def_orig, def_axis) = mesh.infer_radial_axis();
                        let origin = kw
                            .get("origin")
                            .or_else(|| kw.get("at"))
                            .or_else(|| pos.get(1))
                            .map(|v| v.as_vec3(&ctx))
                            .transpose()?
                            .unwrap_or(def_orig);
                        let axis = if let Some(av) = kw.get("axis").or_else(|| pos.get(2)) {
                            parse_dir_vec(av, &ctx)?
                        } else {
                            def_axis
                        };
                        if axis.len_sq() <= 1e-18 {
                            return Err(format!("{ctx}: axis vector must be non-zero"));
                        }
                        mesh.set_tangent_mode(Some(sculta_core::TangentMode::Radial {
                            origin,
                            axis: axis.normalized(),
                        }));
                    }
                    other => {
                        return Err(format!(
                            "{ctx}: unknown tangent mode '{other}' (expected \"mikk\" or \"radial\")"
                        ));
                    }
                }
                Ok(mesh)
            }
            "decal_anchor" | "anchor" => {
                let anchor = parse_decal_anchor_val(&pos, &kw, Some(&mesh), &ctx)?;
                mesh.add_decal_anchor(anchor);
                Ok(mesh)
            }
            "vcolor" | "bake_color" => {
                let mut params = sculta_core::ops::VColorParams::default();
                if let Some(cv) = kw.get("color").or_else(|| pos.first()) {
                    params.color = Some(cv.as_rgba(&ctx)?);
                }
                if let Some(lv) = kw.get("low") {
                    params.low = Some(lv.as_rgba(&ctx)?);
                }
                if let Some(hv) = kw.get("high") {
                    params.high = Some(hv.as_rgba(&ctx)?);
                }
                if params.low.is_some() != params.high.is_some() {
                    return Err(format!(
                        "{ctx}: gradient requires both low= and high= colors"
                    ));
                }
                if let Some(axv) = kw.get("axis") {
                    let s = axv.as_str(&ctx)?;
                    params.axis = match s.to_ascii_lowercase().as_str() {
                        "x" => 0,
                        "y" => 1,
                        "z" => 2,
                        _ => return Err(format!("{ctx}: axis must be x, y, or z (got '{s}')")),
                    };
                }
                if let Some(sv) = kw.get("sun") {
                    params.sun = Some(sv.as_vec3(&ctx)?);
                }
                if let Some(shv) = kw.get("shadow") {
                    params.shadow = Some(shv.as_rgba(&ctx)?);
                }
                if let Some(av) = kw.get("ambient") {
                    params.ambient = av.as_num(&ctx)? as f32;
                }
                if let Some(stv) = kw.get("steps") {
                    params.steps = whole_count(stv.as_num(&ctx)?, &ctx)? as u32;
                }
                if let Some(aov) = kw.get("ao") {
                    params.ao = aov.as_num(&ctx)? as f32;
                }
                if let Some(fv) = kw.get("faces") {
                    let sel_s = fv.as_str(&ctx)?;
                    params.selector =
                        Some(FaceSelector::parse_simple(sel_s).map_err(|e| format!("{ctx}: {e}"))?);
                }
                if let Some(mv) = kw.get("multiply") {
                    params.multiply = mv.as_bool(&ctx)?;
                }
                params.brush = Self::color_brush(&kw, &ctx)?;
                if let Some(brush) = &params.brush {
                    if !mesh.verts.iter().any(|&v| brush.amount(v) > 0.0) && !brush.flat {
                        self.scene.push_warning(format!("{ctx}: the vcolor brush reaches no vertex, so nothing is painted; check at= and radius="));
                    }
                }
                sculta_core::ops::op_vcolor(&mesh, &params).map_err(|e| format!("{ctx}: {e}"))
            }
            "blend" => {
                let mut inputs = vec![mesh];
                match pos.first().or_else(|| kw.get("other")) {
                    Some(Val::List(items)) => {
                        if !items.is_empty() {
                            inputs.extend(mesh_list(items.clone(), &ctx)?);
                        }
                    }
                    Some(v) => inputs.push(v.as_mesh(&ctx)?),
                    None => {}
                }
                // `k=[k0, k1, ...]`: one width per mesh, in order; each mesh joins the ones before it with its own width.
                let (k, ks) = match ["k", "radius", "smooth"].iter().find_map(|key| kw.get(*key)) {
                    Some(Val::List(items)) => {
                        let ks = items.iter().map(|v| v.as_num(&ctx)).collect::<Result<Vec<f64>, _>>()?;
                        if ks.len() != inputs.len() {
                            return Err(format!("{ctx}: k= needs one width per mesh ({} given for {})", ks.len(), inputs.len()));
                        }
                        (ks.iter().fold(0.0_f64, |m, &v| m.max(v)), ks)
                    }
                    Some(v) => (v.as_num(&ctx)?, Vec::new()),
                    None => (0.05, Vec::new()),
                };
                let voxel = num_kw(&kw, &["voxel_size", "voxel"], &ctx)?.unwrap_or(0.0);
                self.sdf_build(&ctx, &inputs, k, 0.0, None, 0.0, voxel, &ks, op_id)
            }
            "offset" => {
                let d = kw
                    .get("d")
                    .or_else(|| kw.get("dist"))
                    .or_else(|| kw.get("distance"))
                    .or_else(|| pos.first())
                    .ok_or(format!("{ctx}: missing distance d"))?
                    .as_num(&ctx)?;
                let clip = match kw.get("clip") {
                    Some(Val::List(items)) => {
                        let mut ms = mesh_list(items.clone(), &ctx)?;
                        let first = ms.remove(0);
                        if ms.is_empty() {
                            Some(first)
                        } else {
                            Some(
                                sculta_core::boolean::boolean_batch(&first, &ms, BoolOp::Union, None, op_id)
                                    .map_err(|e| format!("{ctx}: clip: {e}"))?,
                            )
                        }
                    }
                    Some(v) => Some(v.as_mesh(&ctx)?),
                    None => None,
                };
                let round = num_kw(&kw, &["round"], &ctx)?.unwrap_or(0.0);
                let voxel = num_kw(&kw, &["voxel_size", "voxel"], &ctx)?.unwrap_or(0.0);
                self.sdf_build(&ctx, std::slice::from_ref(&mesh), 0.0, d, clip.as_ref(), round, voxel, &[], op_id)
            }
            "paint" => self.paint_op(&ctx, mesh, &pos, &kw, op_id),
            "remesh" => {
                let vs = kw
                    .get("voxel_size")
                    .or_else(|| kw.get("size"))
                    .or_else(|| pos.first())
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                sculta_core::remesh::remesh_voxel(&mesh, vs, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "bisect" => {
                let n = kw
                    .get("normal")
                    .or_else(|| pos.first())
                    .map(|v| v.as_vec3(&ctx))
                    .transpose()?
                    .unwrap_or(Vec3::Z);
                let offset = kw
                    .get("offset")
                    .or_else(|| pos.get(1))
                    .map(|v| v.as_num(&ctx))
                    .transpose()?
                    .unwrap_or(0.0);
                let clear_inner = kw
                    .get("clear_inner")
                    .or_else(|| pos.get(2))
                    .map(|v| v.as_bool(&ctx))
                    .transpose()?
                    .unwrap_or(false);
                sculta_core::remesh::bisect_mesh(&mesh, n, offset, clear_inner, op_id)
                    .map_err(|e| format!("{ctx}: {e}"))
            }
            "group" => {
                let path = kw
                    .get("path")
                    .or_else(|| kw.get("name"))
                    .or_else(|| pos.first())
                    .ok_or(format!(
                        "{ctx}: missing group path (e.g. | group(\"pavilion/drum\"))"
                    ))?
                    .as_str(&ctx)?;
                let pivot = kw.get("pivot").map(|v| v.as_pivot(&ctx)).transpose()?;
                self.pending_group = Some((path.to_string(), pivot));
                Ok(mesh)
            }
            _ => Err(format!(
                "{ctx}: unknown pipeline op '{op_name}'{}",
                unknown_name_hint(op_name, PIPE_OP_NAMES)
            )),
        }
    }
}

pub fn eval_pipe(scene: &mut Scene, src: &str) -> Result<(), String> {
    eval_pipe_typed(scene, src).map_err(|e| e.to_string())
}

fn parse_dir_vec(v: &Val, ctx: &str) -> Result<Vec3, String> {
    if let Ok(vec) = v.as_vec3(ctx) {
        return Ok(vec);
    }
    let s = v.as_str(ctx)?;
    match s.trim().to_ascii_lowercase().as_str() {
        "x" | "+x" | "right" => Ok(Vec3::X),
        "-x" | "left" => Ok(-Vec3::X),
        "y" | "+y" | "back" => Ok(Vec3::Y),
        "-y" | "front" => Ok(-Vec3::Y),
        "z" | "+z" | "top" => Ok(Vec3::Z),
        "-z" | "bottom" => Ok(-Vec3::Z),
        _ => Err(format!(
            "{ctx}: expected direction vector (x,y,z) or axis/face name (x, y, z, top, bottom, front, back, left, right), got '{s}'"
        )),
    }
}

fn parse_decal_anchor_val(
    pos: &[Val],
    kw: &HashMap<String, Val>,
    target_mesh: Option<&PolyMesh>,
    ctx: &str,
) -> Result<sculta_core::DecalAnchor, String> {
    let name = kw
        .get("name")
        .or_else(|| pos.first())
        .ok_or_else(|| format!("{ctx}: missing anchor name"))?
        .as_str(ctx)?
        .to_string();
    let size_val = kw
        .get("size")
        .or_else(|| pos.get(1))
        .ok_or_else(|| format!("{ctx}: missing size=(width, height[, depth])"))?;
    let size: [f64; 3] = match size_val {
        Val::List(items) if items.len() == 2 => {
            let w = items[0].as_num(ctx)?;
            let h = items[1].as_num(ctx)?;
            let d = (0.25 * w.min(h)).max(1e-3);
            [w, h, d]
        }
        _ => {
            let v = size_val.as_vec3(ctx)?;
            [v.x, v.y, v.z]
        }
    };
    let normal = if let Some(nv) = kw.get("normal").or_else(|| pos.get(3)) {
        parse_dir_vec(nv, ctx)?
    } else {
        Vec3::Z
    };
    let origin = if let Some(av) = kw
        .get("at")
        .or_else(|| kw.get("origin"))
        .or_else(|| pos.get(2))
    {
        av.as_vec3(ctx)?
    } else if let Some(m) = target_mesh.filter(|m| !m.verts.is_empty()) {
        let bb = m.aabb();
        let c = bb.center();
        let n_unit = if normal.len_sq() > 1e-18 {
            normal.normalized()
        } else {
            Vec3::Z
        };
        let half = bb.size() * 0.5;
        let reach = n_unit.x.abs() * half.x + n_unit.y.abs() * half.y + n_unit.z.abs() * half.z;
        c + n_unit * reach
    } else {
        return Err(format!("{ctx}: missing at=(x,y,z) anchor position"));
    };
    let up = kw
        .get("up")
        .or_else(|| pos.get(4))
        .map(|uv| parse_dir_vec(uv, ctx))
        .transpose()?;
    let mode = kw
        .get("mode")
        .or_else(|| pos.get(5))
        .map(|mv| mv.as_str(ctx).map(str::to_string))
        .transpose()?;
    sculta_core::DecalAnchor::try_new(name, origin, normal, up, size, mode)
        .map_err(|e| format!("{ctx}: {e}"))
}

pub fn eval_pipe_typed(scene: &mut Scene, src: &str) -> Result<(), crate::LangError> {
    crate::eval_script_typed(scene, crate::Dialect::Pipe, src).map(|_| ())
}

pub(crate) fn eval_pipe_inner(scene: &mut Scene, src: &str, until: Option<std::time::Instant>) -> Result<(), crate::LangError> {
    let toks = tokenize(src).map_err(crate::LangError::Message)?;
    let mut vars = HashMap::new();
    for (k, &v) in scene.scalars() {
        vars.insert(k.clone(), Val::Num(v));
    }
    let mut p = Parser {
        toks,
        pos: 0,
        depth: 0,
        stmts: 0,
        comp_steps: 0,
        copy_values_left: MAX_COPIED_VALUES,
        join_bytes_left: MAX_JOIN_BYTES,
        macro_depth: 0,
        macro_calls: 0,
        locals: Vec::new(),
        scene,
        vars,
        macros: HashMap::new(),
        last_stmt_bare_selector: None,
        current_target: None,
        stmt_line: 0,
        pending_group: None,
        bool_read_depth: 0,
        consumed_reads: Vec::new(),
        refined_reads: Vec::new(),
        invariant_err: None,
        name_only_mats: HashMap::new(),
    };
    p.run(until).map_err(|msg| {
        p.invariant_err
            .take()
            .unwrap_or(crate::LangError::Message(msg))
    })
}
