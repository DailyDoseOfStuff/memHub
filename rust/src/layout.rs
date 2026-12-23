//! Deterministic 3-D context layout for the knowledge graph.
//!
//! This is a line-for-line port of `server/src/layout.js`. The layout is a pure
//! function of its inputs: the union graph (real edges plus mutual-kNN
//! similarity links) is serialised, hashed with SHA-1, and the digest seeds a
//! mulberry32 PRNG. Coordinates are then relaxed for a fixed number of
//! iterations. Identical data therefore produces identical coordinates, and
//! the returned hash can be used as a cache key.
//!
//! All arithmetic is `f64` to mirror JavaScript numbers, including the order of
//! floating-point operations, so that ports agree bit for bit.

use rayon::prelude::*;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

pub const KNN_K: usize = 6;
pub const MIN_COS: f64 = 0.35;
/// O(N^2) kNN pass; beyond this only real edges link.
pub const MAX_NODES: usize = 2000;
pub const ITERS: usize = 250;
/// Bump when the seed or relaxation changes: part of the layout hash, so old
/// cached coordinates are invalidated instead of served forever.
pub const SEED_GEN: u32 = 3;

const REP: f64 = 25000.0; // pairwise repulsion magnitude (f = REP / d^2)
const GRAV: f64 = 0.0025; // gentle drift toward origin so islands stay reachable without boxing
const SPRING: f64 = 0.15; // link stiffness
const GALAXY_PULL: f64 = 0.04; // member -> core drift per iteration
const CORE_REPEL: f64 = 4.0; // extra repulsion multiplier between two cores
/// Below this node count the parallel repulsion overhead is not worth it.
const PARALLEL_MIN: usize = 128;

/// One edge of the union graph.
///
/// Real edges carry `real = true` and no `sim`. Similarity links carry
/// `real = false` and `sim = Some(cosine)`, with `w` equal to that cosine.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub source: String,
    pub target: String,
    pub w: f64,
    pub real: bool,
    pub sim: Option<f64>,
}

/// Cosine similarity over the shorter of the two vectors.
///
/// Vectors are rounded and not exactly unit length, so both norms are computed.
/// Returns 0 when either vector has zero norm.
pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    let n = a.len().min(b.len());
    for i in 0..n {
        let x = a[i];
        let y = b[i];
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na != 0.0 && nb != 0.0 {
        dot / (na * nb).sqrt()
    } else {
        0.0
    }
}

/// Mutual top-k similarity graph.
///
/// A pair is kept only when each side ranks the other in its own top-k. Ties
/// are broken by id so runs are reproducible. `k == 0` and `max_nodes == 0`
/// fall back to [`KNN_K`] and [`MAX_NODES`] like the JS `||` defaults.
pub fn mutual_knn(
    vectors: &BTreeMap<String, Vec<f64>>,
    k: usize,
    min_cos: f64,
    max_nodes: usize,
) -> Vec<Link> {
    let k = if k > 0 { k } else { KNN_K };
    let max_nodes = if max_nodes == 0 { MAX_NODES } else { max_nodes };

    // JS Object.entries order is insertion order; a BTreeMap gives sorted order,
    // which is the order the rest of this port (and the hash) assumes.
    let entries: Vec<(&String, &Vec<f64>)> = vectors
        .iter()
        .filter(|(id, v)| !id.is_empty() && !v.is_empty())
        .take(max_nodes)
        .collect();

    // top[i] holds indices into `entries`, in ranking order (best first).
    let compute_row = |i: usize| -> Vec<usize> {
        let mut cand: Vec<(usize, f64)> = Vec::new();
        for j in 0..entries.len() {
            if i == j {
                continue;
            }
            let c = cosine(entries[i].1, entries[j].1);
            if c >= min_cos {
                cand.push((j, c));
            }
        }
        // Descending cosine, ties by id ascending.
        cand.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(Ordering::Equal)
                .then_with(|| entries[a.0].0.cmp(entries[b.0].0))
        });
        cand.truncate(k);
        cand.into_iter().map(|(j, _)| j).collect()
    };
    let top: Vec<Vec<usize>> = if entries.len() >= PARALLEL_MIN {
        (0..entries.len()).into_par_iter().map(compute_row).collect()
    } else {
        (0..entries.len()).map(compute_row).collect()
    };

    let mut out: Vec<Link> = Vec::new();
    let mut seen: BTreeSet<(usize, usize)> = BTreeSet::new();
    for i in 0..entries.len() {
        for &o in &top[i] {
            if !top[o].contains(&i) {
                continue;
            }
            let (a, b) = if entries[i].0 < entries[o].0 {
                (i, o)
            } else {
                (o, i)
            };
            if !seen.insert((a, b)) {
                continue;
            }
            let sim = cosine(entries[a].1, entries[b].1);
            out.push(Link {
                source: entries[a].0.clone(),
                target: entries[b].0.clone(),
                w: sim,
                real: false,
                sim: Some(sim),
            });
        }
    }
    out.sort_by(|x, y| {
        x.source
            .cmp(&y.source)
            .then_with(|| x.target.cmp(&y.target))
    });
    out
}

/// Union graph: real edges first (first edge per pair wins), then similarity
/// links for pairs not already present. Output is sorted by source, target,
/// then descending weight.
pub fn build_links(
    nodes: &BTreeSet<String>,
    vectors: &BTreeMap<String, Vec<f64>>,
    edges: &[(String, String, f64)],
    k: usize,
    min_cos: f64,
    max_nodes: usize,
) -> Vec<Link> {
    let mut links: Vec<Link> = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();

    for (s, t, w) in edges {
        if s.is_empty() || t.is_empty() || s == t {
            continue;
        }
        if !nodes.contains(s) || !nodes.contains(t) {
            continue;
        }
        let key = if s < t {
            (s.clone(), t.clone())
        } else {
            (t.clone(), s.clone())
        };
        // One link per pair; the first real edge wins.
        if !seen.insert(key) {
            continue;
        }
        let w = if *w > 0.0 { *w } else { 1.0 };
        let (source, target) = if s < t {
            (s.clone(), t.clone())
        } else {
            (t.clone(), s.clone())
        };
        links.push(Link {
            source,
            target,
            w,
            real: true,
            sim: None,
        });
    }

    for l in mutual_knn(vectors, k, min_cos, max_nodes) {
        if !nodes.contains(&l.source) || !nodes.contains(&l.target) {
            continue;
        }
        let key = if l.source < l.target {
            (l.source.clone(), l.target.clone())
        } else {
            (l.target.clone(), l.source.clone())
        };
        if !seen.insert(key) {
            continue;
        }
        let sim = l.sim.unwrap_or(l.w);
        links.push(Link {
            source: l.source,
            target: l.target,
            w: sim,
            real: false,
            sim: Some(sim),
        });
    }

    links.sort_by(|x, y| {
        x.source
            .cmp(&y.source)
            .then_with(|| x.target.cmp(&y.target))
            .then_with(|| y.w.partial_cmp(&x.w).unwrap_or(Ordering::Equal))
    });
    links
}

/// Data fingerprint used as the layout cache key.
///
/// The payload is byte-identical to `JSON.stringify({ids, vh, links, iters,
/// types})` in the JS module. `serde_json` maps sort their keys, which would
/// reorder `source`/`target`/`w` and change every hash, so the object is
/// written by hand in JS insertion order. Strings are escaped by serde_json,
/// and numbers use a JS-compatible formatter (integrals print without `.0`).
pub fn layout_hash(
    node_vectors: &BTreeMap<String, Vec<f64>>,
    hashes: &BTreeMap<String, String>,
    links: &[Link],
    types: Option<&BTreeMap<String, String>>,
) -> String {
    let mut s = String::with_capacity(128 + links.len() * 64);
    s.push_str("{\"ids\":[");
    for (i, id) in node_vectors.keys().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&json_str(id));
    }
    s.push_str("],\"vh\":[");
    for (i, id) in node_vectors.keys().enumerate() {
        if i > 0 {
            s.push(',');
        }
        match hashes.get(id) {
            Some(h) => s.push_str(&json_str(h)),
            None => s.push_str("null"),
        }
    }
    s.push_str("],\"links\":");
    write_links_json(&mut s, links);
    s.push_str(",\"iters\":");
    s.push_str(&ITERS.to_string());
    s.push_str(",\"seed\":");
    s.push_str(&SEED_GEN.to_string());
    if let Some(t) = types {
        s.push_str(",\"types\":{");
        for (i, (id, ty)) in t.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            s.push_str(&json_str(id));
            s.push(':');
            s.push_str(&json_str(ty));
        }
        s.push('}');
    }
    s.push('}');
    sha1_hex(s.as_bytes())[..16].to_string()
}

/// Force relaxation. Returns `(hash, positions)` with coordinates rounded to
/// one decimal. `ids` order is preserved exactly: it drives PRNG draw order.
pub fn compute_layout(
    ids: &[String],
    links: &[Link],
    node_vectors: &BTreeMap<String, Vec<f64>>,
    hashes: &BTreeMap<String, String>,
    types: Option<&BTreeMap<String, String>>,
) -> (String, BTreeMap<String, [f64; 3]>) {
    let n = ids.len();
    // JS omits `types` when it is empty, keeping old hashes byte-stable.
    let types_arg = types.filter(|t| !t.is_empty());
    let hash = layout_hash(node_vectors, hashes, links, types_arg);
    let mut positions: BTreeMap<String, [f64; 3]> = BTreeMap::new();
    if n == 0 {
        return (hash, positions);
    }

    // --- galaxy membership --------------------------------------------------
    let centers: BTreeSet<&str> = match types_arg {
        Some(t) => t
            .iter()
            .filter(|(_, v)| v.as_str() == "project")
            .map(|(k, _)| k.as_str())
            .collect(),
        None => BTreeSet::new(),
    };

    let mut member_of: BTreeMap<&str, &str> = BTreeMap::new();
    if !centers.is_empty() {
        for l in links {
            if !l.real {
                continue;
            }
            let s_core = centers.contains(l.source.as_str());
            let t_core = centers.contains(l.target.as_str());
            if s_core && t_core {
                continue;
            }
            if s_core {
                member_of
                    .entry(l.target.as_str())
                    .or_insert(l.source.as_str());
            } else if t_core {
                member_of
                    .entry(l.source.as_str())
                    .or_insert(l.target.as_str());
            }
        }
    }

    let by_id: BTreeMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let mut center_flag = vec![0u8; n]; // 1 = project core
    let mut member_core = vec![-1i32; n]; // member's core index, -1 = none
    for id in &centers {
        if let Some(&i) = by_id.get(id) {
            center_flag[i] = 1;
        }
    }
    for (member, core) in &member_of {
        if centers.contains(*member) {
            continue;
        }
        if let (Some(&i), Some(&c)) = (by_id.get(member), by_id.get(core)) {
            member_core[i] = c as i32;
        }
    }

    let mut springs: Vec<(usize, usize, f64)> = Vec::with_capacity(links.len());
    for l in links {
        let (a, b) = match (by_id.get(l.source.as_str()), by_id.get(l.target.as_str())) {
            (Some(&a), Some(&b)) => (a, b),
            _ => continue,
        };
        springs.push((a, b, rest_length(l)));
    }

    // --- deterministic seeding ---------------------------------------------
    let mut seedbuf = String::from("[");
    write_ids_json(&mut seedbuf, ids);
    seedbuf.push(',');
    write_links_json(&mut seedbuf, links);
    seedbuf.push_str(",250]");
    let digest = sha1_digest(seedbuf.as_bytes());
    let mut seed = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    if seed == 0 {
        seed = 1;
    }
    let mut pr = Mulberry32 { a: seed };

    let r0 = 70.0 * icbrt(n as f64);
    let mut pos = vec![0.0f64; n * 3];
    for i in 0..n {
        // Uniform direction on a sphere by rejection (no sin/cos: libm rounding
        // differs between V8 and Rust), radial shell spread by icbrt.
        let u1 = pr.next().max(1e-9);
        let u4 = pr.next();
        let (ux, uy, uz) = loop {
            let x = 2.0 * pr.next() - 1.0;
            let y = 2.0 * pr.next() - 1.0;
            let z = 2.0 * pr.next() - 1.0;
            let r2 = x * x + y * y + z * z;
            if r2 > 1.0 || r2 == 0.0 {
                continue;
            }
            let inv = 1.0 / r2.sqrt();
            break (x * inv, y * inv, z * inv);
        };
        let rad = r0 * (0.2 + 0.8 * icbrt(u1)) * (0.5 + u4);
        pos[i * 3] = rad * ux;
        pos[i * 3 + 1] = rad * uy;
        pos[i * 3 + 2] = rad * uz;
    }

    // --- relaxation ---------------------------------------------------------
    let mut disp = vec![0.0f64; n * 3];
    for it in 0..ITERS {
        for d in disp.iter_mut() {
            *d = 0.0;
        }
        let max_step = 80.0 * (1.0 - it as f64 / ITERS as f64) + 4.0;

        // Repulsion over all pairs; two galaxy cores push harder.
        //
        // For a given node k the sequential loop touches `disp[k]` in a fixed
        // order: first the pairs (i, k) with i < k (subtracted), then the pairs
        // (k, j) with j > k (added). Computing each node's accumulator in that
        // same order makes the parallel path bit-identical to the sequential
        // one, because every node writes only its own three slots.
        repulse(&pos, &mut disp, &center_flag, max_step, n >= PARALLEL_MIN);
        // Springs.
        for &(a, b, l) in &springs {
            let pa = a * 3;
            let pb = b * 3;
            let dx = pos[pb] - pos[pa];
            let dy = pos[pb + 1] - pos[pa + 1];
            let dz = pos[pb + 2] - pos[pa + 2];
            let mut d = (dx * dx + dy * dy + dz * dz).sqrt();
            if d == 0.0 {
                d = 1.0;
            }
            let f = SPRING * (d - l) / d;
            disp[pa] += dx * f;
            disp[pa + 1] += dy * f;
            disp[pa + 2] += dz * f;
            disp[pb] -= dx * f;
            disp[pb + 1] -= dy * f;
            disp[pb + 2] -= dz * f;
        }

        // Radial step clamping (never per-axis, which would squash into a cube),
        // gentle centering, and galaxy drift.
        for (i, &c) in member_core.iter().enumerate().take(n) {
            let p = i * 3;
            let (dx, dy, dz) = clamp_vec3(disp[p], disp[p + 1], disp[p + 2], max_step);
            pos[p] += dx - pos[p] * GRAV;
            pos[p + 1] += dy - pos[p + 1] * GRAV;
            pos[p + 2] += dz - pos[p + 2] * GRAV;
            if c >= 0 {
                let cp = c as usize * 3;
                pos[p] += (pos[cp] - pos[p]) * GALAXY_PULL;
                pos[p + 1] += (pos[cp + 1] - pos[p + 1]) * GALAXY_PULL;
                pos[p + 2] += (pos[cp + 2] - pos[p + 2]) * GALAXY_PULL;
            }
        }
    }

    for i in 0..n {
        positions.insert(
            ids[i].clone(),
            [
                round1(pos[i * 3]),
                round1(pos[i * 3 + 1]),
                round1(pos[i * 3 + 2]),
            ],
        );
    }
    (hash, positions)
}

/// Accumulate pairwise repulsion into `disp`.
///
/// The parallel path is bit-identical to the sequential one: for a given node
/// k the sequential loop touches `disp[k]` first through the pairs (i, k) with
/// i < k (subtracted) and then through the pairs (k, j) with j > k (added).
/// Each parallel task replays exactly that order for its own node and writes
/// only its own three slots.
fn repulse(pos: &[f64], disp: &mut [f64], center_flag: &[u8], max_step: f64, parallel: bool) {
    let n = center_flag.len();
    debug_assert_eq!(pos.len(), n * 3);
    debug_assert_eq!(disp.len(), n * 3);

    if parallel {
        disp.par_chunks_mut(3).enumerate().for_each(|(i, d)| {
            let pi = i * 3;
            let (px, py, pz) = (pos[pi], pos[pi + 1], pos[pi + 2]);
            let mut ax = 0.0;
            let mut ay = 0.0;
            let mut az = 0.0;
            for j in 0..i {
                let pj = j * 3;
                let boost = if center_flag[j] != 0 && center_flag[i] != 0 {
                    CORE_REPEL
                } else {
                    1.0
                };
                let (fx, fy, fz) = pair_force(
                    pos[pj] - px,
                    pos[pj + 1] - py,
                    pos[pj + 2] - pz,
                    boost,
                    max_step,
                );
                ax -= fx;
                ay -= fy;
                az -= fz;
            }
            for j in (i + 1)..n {
                let pj = j * 3;
                let boost = if center_flag[i] != 0 && center_flag[j] != 0 {
                    CORE_REPEL
                } else {
                    1.0
                };
                let (fx, fy, fz) = pair_force(
                    px - pos[pj],
                    py - pos[pj + 1],
                    pz - pos[pj + 2],
                    boost,
                    max_step,
                );
                ax += fx;
                ay += fy;
                az += fz;
            }
            d[0] = ax;
            d[1] = ay;
            d[2] = az;
        });
    } else {
        for i in 0..n {
            let pi = i * 3;
            for j in (i + 1)..n {
                let pj = j * 3;
                let boost = if center_flag[i] != 0 && center_flag[j] != 0 {
                    CORE_REPEL
                } else {
                    1.0
                };
                let (fx, fy, fz) = pair_force(
                    pos[pi] - pos[pj],
                    pos[pi + 1] - pos[pj + 1],
                    pos[pi + 2] - pos[pj + 2],
                    boost,
                    max_step,
                );
                disp[pi] += fx;
                disp[pi + 1] += fy;
                disp[pi + 2] += fz;
                disp[pj] -= fx;
                disp[pj + 1] -= fy;
                disp[pj + 2] -= fz;
            }
        }
    }
}

/// Repulsion between one ordered pair, with the step cap applied to the vector
/// norm. Returns the displacement contribution along the `dx, dy, dz` direction.
#[inline]
fn pair_force(dx: f64, dy: f64, dz: f64, boost: f64, max_step: f64) -> (f64, f64, f64) {
    let d2 = dx * dx + dy * dy + dz * dz;
    // JS uses `Math.sqrt(d2) || 1`; the zero case yields zero force because
    // every component is zero.
    let mut d = d2.sqrt();
    if d == 0.0 {
        d = 1.0;
    }
    let f = (REP * boost / d2).min(max_step) / d;
    (dx * f, dy * f, dz * f)
}

/// Link rest length: real edges pull tight at 60; similarity links stretch as
/// cosine weakens (0.35 -> 130, 1.0 -> 60).
fn rest_length(l: &Link) -> f64 {
    let w = if l.w.is_nan() {
        0.0
    } else {
        l.w.clamp(0.0, 1.0)
    };
    if l.real {
        60.0
    } else {
        let t = ((w - MIN_COS) / (1.0 - MIN_COS)).max(0.0);
        130.0 - 70.0 * t
    }
}

/// Cube root via the same fixed binary search as JS `icbrt`: only +, *, / and
/// comparisons, so every bit matches (libm `cbrt` differs by an ulp).
#[allow(clippy::neg_cmp_op_on_partial_ord)] // NaN must take the early return
fn icbrt(x: f64) -> f64 {
    if !(x > 0.0) {
        return 0.0;
    }
    let mut lo = 0.0f64;
    let mut hi = if x > 1.0 { x } else { 1.0 };
    for _ in 0..64 {
        let mid = (lo + hi) / 2.0;
        if mid * mid * mid < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    (lo + hi) / 2.0
}

fn clamp_vec3(dx: f64, dy: f64, dz: f64, max: f64) -> (f64, f64, f64) {
    let mag = (dx * dx + dy * dy + dz * dz).sqrt();
    if mag > max && mag > 0.0 {
        let s = max / mag;
        (dx * s, dy * s, dz * s)
    } else {
        (dx, dy, dz)
    }
}

/// JS `Math.round(v * 10) / 10`.
///
/// `f64::round` rounds halves away from zero, while JS rounds half up
/// (toward +infinity), so use `floor(x + 0.5)`. Negative zero is normalised to
/// positive zero because JSON output prints `-0.0` for it.
fn round1(v: f64) -> f64 {
    let r = (v * 10.0 + 0.5).floor() / 10.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

// --- serialisation ----------------------------------------------------------

fn json_str(s: &str) -> String {
    // Escaping matches JSON.stringify for the id/hash/type strings we emit.
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

fn write_ids_json(out: &mut String, ids: &[String]) {
    out.push('[');
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&json_str(id));
    }
    out.push(']');
}

fn write_links_json(out: &mut String, links: &[Link]) {
    out.push('[');
    for (i, l) in links.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str("{\"source\":");
        out.push_str(&json_str(&l.source));
        out.push_str(",\"target\":");
        out.push_str(&json_str(&l.target));
        out.push_str(",\"w\":");
        out.push_str(&js_num(l.w));
        if l.real {
            // Real links store `real: 1` and no `sim` field.
            out.push_str(",\"real\":1");
        } else {
            out.push_str(",\"sim\":");
            out.push_str(&js_num(l.sim.unwrap_or(l.w)));
        }
        out.push('}');
    }
    out.push(']');
}

/// ECMAScript `Number#toString` for the values this module emits.
///
/// Integers print without a fractional part (JS `1`, not Rust `1.0`), plain
/// decimals use the shortest round-trip digits, and positive exponents carry
/// the `e+` that JS writes. Non-finite values become `null` like
/// `JSON.stringify`.
fn js_num(v: f64) -> String {
    if !v.is_finite() {
        return "null".to_string();
    }
    if v == 0.0 {
        return "0".to_string();
    }
    let abs = v.abs();
    if v.fract() == 0.0 && abs < 1e21 {
        return format!("{}", v as i128);
    }
    let raw = serde_json::to_string(&v).unwrap_or_else(|_| "0".to_string());
    // JS uses fixed notation for 1e-6 <= |v| < 1e21.
    if (1e-6..1e21).contains(&abs) {
        if let Some(expanded) = expand_scientific(&raw) {
            return expanded;
        }
        return raw;
    }
    // Scientific notation: JS always signs a positive exponent.
    match raw.find('e') {
        Some(i) => {
            let (mantissa, exp) = raw.split_at(i + 1);
            if exp.starts_with('-') || exp.starts_with('+') {
                raw
            } else {
                format!("{}~{}", mantissa, exp)
            }
        }
        None => raw,
    }
}

/// Expand `1.5e3` / `1e-7` style output to fixed notation.
fn expand_scientific(s: &str) -> Option<String> {
    let e = s.find('e')?;
    let (mantissa, exp_part) = s.split_at(e);
    let exp: i32 = exp_part[1..].parse().ok()?;
    let negative = mantissa.starts_with('-');
    let m = mantissa.trim_start_matches('-');
    let (int_part, frac_part) = match m.find('.') {
        Some(dot) => (&m[..dot], &m[dot + 1..]),
        None => (m, ""),
    };
    let mut digits = String::with_capacity(int_part.len() + frac_part.len());
    digits.push_str(int_part);
    digits.push_str(frac_part);
    let point = int_part.len() as i32 + exp;
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if point <= 0 {
        out.push_str("0.");
        for _ in 0..(-point) {
            out.push('0');
        }
        out.push_str(&digits);
    } else if point as usize >= digits.len() {
        out.push_str(&digits);
        for _ in 0..(point as usize - digits.len()) {
            out.push('0');
        }
    } else {
        out.push_str(&digits[..point as usize]);
        out.push('.');
        out.push_str(&digits[point as usize..]);
    }
    Some(out)
}

// --- mulberry32 -------------------------------------------------------------

struct Mulberry32 {
    a: u32,
}

impl Mulberry32 {
    fn next(&mut self) -> f64 {
        // Exact port of the JS: wrapping int32 arithmetic, no global state.
        let a = self.a.wrapping_add(0x6D2B79F5);
        let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
        t = (t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61))) ^ t;
        self.a = a;
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

// --- SHA-1 ------------------------------------------------------------------

/// Small self-contained SHA-1 so the module needs no extra crate and hashes
/// stay identical to Node's `crypto.createHash('sha1')`.
fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (data.len() as u64).wrapping_mul(8);

    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 80];
        for (i, word) in w.iter_mut().take(16).enumerate() {
            *word = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha1_hex(data: &[u8]) -> String {
    let digest = sha1_digest(data);
    let mut s = String::with_capacity(40);
    for b in digest {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &[f64])]) -> BTreeMap<String, Vec<f64>> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_vec()))
            .collect()
    }

    fn hashes(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn nodes(ids: &[&str]) -> BTreeSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn sha1_matches_reference() {
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn js_number_formatting_matches_json_stringify() {
        assert_eq!(js_num(1.0), "1");
        assert_eq!(js_num(2.0), "2");
        assert_eq!(js_num(0.5), "0.5");
        assert_eq!(js_num(0.9068294201074371), "0.9068294201074371");
        assert_eq!(js_num(1e-7), "1e-7");
        assert_eq!(js_num(1.5e-7), "1.5e-7");
        assert_eq!(js_num(1e21), "1e+21");
        assert_eq!(js_num(1.5e21), "1.5e+21");
        assert_eq!(js_num(0.000001), "0.000001");
        assert_eq!(js_num(1.2345678901234567e-6), "0.0000012345678901234567");
        assert_eq!(js_num(-0.0), "0");
        assert_eq!(js_num(f64::INFINITY), "null");
    }

    // Same input twice => identical coordinates and hash.
    #[test]
    fn layout_is_deterministic() {
        let vectors = map(&[
            ("a", &[1.0f64, 0.0]),
            ("b", &[0.9f64, 0.1]),
            ("c", &[0.0f64, 1.0]),
            ("p", &[0.5f64, 0.5]),
        ]);
        let nodes = nodes(&["a", "b", "c", "p"]);
        let edges = vec![
            ("p".to_string(), "a".to_string(), 1.0),
            ("p".to_string(), "b".to_string(), 1.0),
            ("a".to_string(), "c".to_string(), 1.0),
        ];
        let links = build_links(&nodes, &vectors, &edges, 6, 0.35, 2000);
        let ids: Vec<String> = nodes.iter().cloned().collect();
        let hs = hashes(&[("a", "h1"), ("b", "h2")]);
        let types: BTreeMap<String, String> = [("p".to_string(), "project".to_string())]
            .into_iter()
            .collect();

        let (h1, p1) = compute_layout(&ids, &links, &vectors, &hs, Some(&types));
        let (h2, p2) = compute_layout(&ids, &links, &vectors, &hs, Some(&types));
        assert_eq!(h1, h2);
        assert_eq!(p1, p2);
        assert_eq!(p1.len(), 4);
        for (_, p) in p1 {
            assert!(p.iter().all(|v| v.is_finite()));
        }
    }

    // Real edges win over similarity links and pairs are deduped; output order
    // is source asc, target asc.
    #[test]
    fn links_are_deduped_with_real_first() {
        let vectors = map(&[("a", &[1.0f64, 0.0]), ("b", &[0.9f64, 0.1])]);
        let nodes = nodes(&["a", "b"]);
        let edges = vec![
            ("b".to_string(), "a".to_string(), 2.0),
            ("a".to_string(), "b".to_string(), 5.0), // duplicate pair, ignored
        ];
        let links = build_links(&nodes, &vectors, &edges, 6, 0.35, 2000);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].source, "a");
        assert_eq!(links[0].target, "b");
        assert_eq!(links[0].w, 2.0);
        assert!(links[0].real);
        assert_eq!(links[0].sim, None);

        // Without real edges the mutual-kNN link appears with w = cosine.
        let sim_only = build_links(&nodes, &vectors, &[], 6, 0.35, 2000);
        assert_eq!(sim_only.len(), 1);
        assert!(!sim_only[0].real);
        assert!((sim_only[0].w - cosine(&vectors["a"], &vectors["b"])).abs() < 1e-12);
    }

    // Hash payload byte order is fixed: ids, vh, links, iters, types, with
    // `source,target,w,real` field order and no `.0` on integral numbers.
    #[test]
    fn hash_matches_hand_checked_payload() {
        let vectors = map(&[("a", &[1.0f64, 0.0])]);
        let hs = hashes(&[("a", "h1")]);
        let links = vec![
            Link {
                source: "a".to_string(),
                target: "b".to_string(),
                w: 1.0,
                real: true,
                sim: None,
            },
            Link {
                source: "b".to_string(),
                target: "c".to_string(),
                w: 0.8,
                real: false,
                sim: Some(0.8),
            },
        ];
        let types: BTreeMap<String, String> = [("a".to_string(), "project".to_string())]
            .into_iter()
            .collect();
        let expected_payload = concat!(
            "{\"ids\":[\"a\"],\"vh\":[\"h1\"],",
            "\"links\":[",
            "{\"source\":\"a\",\"target\":\"b\",\"w\":1,\"real\":1},",
            "{\"source\":\"b\",\"target\":\"c\",\"w\":0.8,\"sim\":0.8}",
            "],\"iters\":250,\"seed\":3,\"types\":{\"a\":\"project\"}}"
        );
        assert_eq!(
            sha1_hex(expected_payload.as_bytes())[..16].to_string(),
            layout_hash(&vectors, &hs, &links, Some(&types))
        );

        // `types` is omitted when absent.
        let expected_no_types = concat!(
            "{\"ids\":[\"a\"],\"vh\":[\"h1\"],",
            "\"links\":[",
            "{\"source\":\"a\",\"target\":\"b\",\"w\":1,\"real\":1},",
            "{\"source\":\"b\",\"target\":\"c\",\"w\":0.8,\"sim\":0.8}",
            "],\"iters\":250,\"seed\":3}"
        );
        let hashed_no_types = layout_hash(&vectors, &hs, &links, None);
        assert_eq!(sha1_hex(expected_no_types.as_bytes())[..16].to_string(), hashed_no_types);
    }

    // A project core and its attached members form a galaxy; coordinates stay
    // finite and the hash is populated.
    #[test]
    fn galaxy_members_stay_finite() {
        let vectors = map(&[
            ("p", &[1.0f64, 0.0, 0.0]),
            ("m1", &[0.8f64, 0.2, 0.0]),
            ("m2", &[0.7f64, 0.3, 0.0]),
            ("far", &[0.0f64, 0.0, 1.0]),
        ]);
        let nodes = nodes(&["p", "m1", "m2", "far"]);
        let edges = vec![
            ("p".to_string(), "m1".to_string(), 1.0),
            ("p".to_string(), "m2".to_string(), 1.0),
        ];
        let links = build_links(&nodes, &vectors, &edges, 6, 0.35, 2000);
        let ids: Vec<String> = nodes.iter().cloned().collect();
        let types: BTreeMap<String, String> = [
            ("p".to_string(), "project".to_string()),
            ("m1".to_string(), "note".to_string()),
            ("m2".to_string(), "note".to_string()),
            ("far".to_string(), "note".to_string()),
        ]
        .into_iter()
        .collect();

        let (hash, positions) =
            compute_layout(&ids, &links, &vectors, &BTreeMap::new(), Some(&types));
        assert_eq!(hash.len(), 16);
        assert_eq!(positions.len(), 4);
        for p in positions.values() {
            assert!(p.iter().all(|v| v.is_finite()), "position must be finite");
        }
    }

    #[test]
    fn parallel_repulsion_matches_sequential_bits() {
        let n = 300usize;
        let mut pos = vec![0.0f64; n * 3];
        for (i, v) in pos.iter_mut().enumerate() {
            // Deterministic but non-degenerate coordinates.
            *v = ((i * 37 + 11) % 211) as f64 * 0.5 - 50.0;
        }
        let center_flag: Vec<u8> = (0..n).map(|i| if i % 97 == 0 { 1 } else { 0 }).collect();
        let mut a = vec![0.0f64; n * 3];
        let mut b = vec![0.0f64; n * 3];
        repulse(&pos, &mut a, &center_flag, 13.0, false);
        repulse(&pos, &mut b, &center_flag, 13.0, true);
        assert_eq!(a, b, "parallel repulsion must be bit-identical");
    }
}
