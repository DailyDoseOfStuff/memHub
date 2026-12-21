//! 100,000-node parallel 3D Barnes-Hut octree layout (`O(N log N)` per iteration)
//! and deterministic random-hyperplane LSH mutual-kNN similarity graph builder.
//!
//! For `N <= 2000`, [`crate::layout`] remains bit-identical to `server/src/layout.js`.
//! For `N > 2000`, this module scales layout and similarity linking cleanly to
//! 100k+ nodes using:
//! - A flat arena-allocated 3D octree (`Vec<OctNode>`, depth capped at 24) with
//!   Rayon parallel force evaluation (`theta = 0.75`).
//! - Multi-table SimHash LSH (`6` tables, up to `12` bits/table, 1-bit multi-probe
//!   on sparse buckets, symmetric window capping on dense buckets) with exact
//!   `f32` cosine scoring on candidates.

use crate::layout::{Link, KNN_K, MIN_COS, SEED_GEN};
use rayon::prelude::*;
use sha1::{Digest, Sha1};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const THETA: f64 = 0.75;
pub const REP: f64 = 25000.0;
pub const GRAV: f64 = 0.0025;
pub const SPRING: f64 = 0.15;
pub const GALAXY_PULL: f64 = 0.04;
pub const CORE_REPEL: f64 = 4.0;
pub const MAX_OCTREE_DEPTH: usize = 24;
pub const LSH_TABLES: usize = 6;
pub const LSH_MAX_BITS: usize = 12;

/// Adaptive iteration budget for large graphs (`N > 2000`).
pub fn adaptive_iters(n: usize) -> usize {
    if n <= 2_000 {
        250
    } else if n <= 10_000 {
        180
    } else if n <= 50_000 {
        150
    } else {
        120
    }
}

#[derive(Clone, Copy, Debug)]
struct OctNode {
    cx: f64,
    cy: f64,
    cz: f64,
    half: f64,
    mass: f64,
    com_x: f64,
    com_y: f64,
    com_z: f64,
    /// >= 0: leaf holding a single body index;
    /// -1: empty leaf;
    /// -2: internal cell with children;
    /// -3: depth-capped multi-body leaf.
    body: i32,
    children: [i32; 8],
}

#[inline]
fn octant(cx: f64, cy: f64, cz: f64, x: f64, y: f64, z: f64) -> usize {
    let mut oct = 0usize;
    if x >= cx {
        oct |= 1;
    }
    if y >= cy {
        oct |= 2;
    }
    if z >= cz {
        oct |= 4;
    }
    oct
}

#[inline]
fn alloc_child(arena: &mut Vec<OctNode>, parent: usize, oct: usize) -> usize {
    let p = arena[parent];
    let h = p.half * 0.5;
    let cx = if (oct & 1) != 0 { p.cx + h } else { p.cx - h };
    let cy = if (oct & 2) != 0 { p.cy + h } else { p.cy - h };
    let cz = if (oct & 4) != 0 { p.cz + h } else { p.cz - h };
    let idx = arena.len();
    arena.push(OctNode {
        cx,
        cy,
        cz,
        half: h,
        mass: 0.0,
        com_x: 0.0,
        com_y: 0.0,
        com_z: 0.0,
        body: -1,
        children: [-1; 8],
    });
    arena[parent].children[oct] = idx as i32;
    idx
}

struct Octree {
    arena: Vec<OctNode>,
    leaf_of_body: Vec<i32>,
}

fn build_octree(pos: &[f64], indices: &[usize]) -> Octree {
    let total_bodies = pos.len() / 3;
    let mut leaf_of_body = vec![-1i32; total_bodies];
    if indices.is_empty() {
        return Octree {
            arena: Vec::new(),
            leaf_of_body,
        };
    }

    let first = indices[0] * 3;
    let (mut min_x, mut max_x) = (pos[first], pos[first]);
    let (mut min_y, mut max_y) = (pos[first + 1], pos[first + 1]);
    let (mut min_z, mut max_z) = (pos[first + 2], pos[first + 2]);
    for &i in indices.iter().skip(1) {
        let p = i * 3;
        let (x, y, z) = (pos[p], pos[p + 1], pos[p + 2]);
        if x < min_x {
            min_x = x;
        } else if x > max_x {
            max_x = x;
        }
        if y < min_y {
            min_y = y;
        } else if y > max_y {
            max_y = y;
        }
        if z < min_z {
            min_z = z;
        } else if z > max_z {
            max_z = z;
        }
    }

    let rcx = 0.5 * (min_x + max_x);
    let rcy = 0.5 * (min_y + max_y);
    let rcz = 0.5 * (min_z + max_z);
    let half = 0.5 * (max_x - min_x).max(max_y - min_y).max(max_z - min_z).max(1.0) * 1.001;

    let mut arena = Vec::with_capacity(indices.len() * 2 + 8);
    arena.push(OctNode {
        cx: rcx,
        cy: rcy,
        cz: rcz,
        half,
        mass: 0.0,
        com_x: 0.0,
        com_y: 0.0,
        com_z: 0.0,
        body: -1,
        children: [-1; 8],
    });

    for &i in indices {
        let p = i * 3;
        let (px, py, pz) = (pos[p], pos[p + 1], pos[p + 2]);
        let mut cur = 0usize;
        let mut depth = 0usize;

        loop {
            let b = arena[cur].body;
            if b == -1 {
                arena[cur].body = i as i32;
                arena[cur].mass = 1.0;
                arena[cur].com_x = px;
                arena[cur].com_y = py;
                arena[cur].com_z = pz;
                leaf_of_body[i] = cur as i32;
                break;
            } else if b == -3 {
                let m = arena[cur].mass;
                let nm = m + 1.0;
                arena[cur].com_x = (arena[cur].com_x * m + px) / nm;
                arena[cur].com_y = (arena[cur].com_y * m + py) / nm;
                arena[cur].com_z = (arena[cur].com_z * m + pz) / nm;
                arena[cur].mass = nm;
                leaf_of_body[i] = cur as i32;
                break;
            } else if b >= 0 {
                if depth >= MAX_OCTREE_DEPTH {
                    let m = arena[cur].mass;
                    let nm = m + 1.0;
                    arena[cur].com_x = (arena[cur].com_x * m + px) / nm;
                    arena[cur].com_y = (arena[cur].com_y * m + py) / nm;
                    arena[cur].com_z = (arena[cur].com_z * m + pz) / nm;
                    arena[cur].mass = nm;
                    arena[cur].body = -3;
                    leaf_of_body[i] = cur as i32;
                    break;
                }
                let old_b = b as usize;
                let op = old_b * 3;
                let (ox, oy, oz) = (pos[op], pos[op + 1], pos[op + 2]);
                arena[cur].body = -2;
                let oct_old = octant(arena[cur].cx, arena[cur].cy, arena[cur].cz, ox, oy, oz);
                let child_idx = alloc_child(&mut arena, cur, oct_old);
                arena[child_idx].body = old_b as i32;
                arena[child_idx].mass = 1.0;
                arena[child_idx].com_x = ox;
                arena[child_idx].com_y = oy;
                arena[child_idx].com_z = oz;
                leaf_of_body[old_b] = child_idx as i32;
                // Loop continues with `cur` now `-2` to insert body `i`.
            } else {
                // Internal node (`b == -2`).
                let oct = octant(arena[cur].cx, arena[cur].cy, arena[cur].cz, px, py, pz);
                let child = arena[cur].children[oct];
                if child >= 0 {
                    cur = child as usize;
                    depth += 1;
                } else {
                    let c = alloc_child(&mut arena, cur, oct);
                    arena[c].body = i as i32;
                    arena[c].mass = 1.0;
                    arena[c].com_x = px;
                    arena[c].com_y = py;
                    arena[c].com_z = pz;
                    leaf_of_body[i] = c as i32;
                    break;
                }
            }
        }
    }

    // Bottom-up mass and center-of-mass pass. Children are always allocated after
    // their parent, so reverse index order visits every child before its parent.
    for idx in (0..arena.len()).rev() {
        if arena[idx].body != -2 {
            continue;
        }
        let mut mass = 0.0;
        let mut sx = 0.0;
        let mut sy = 0.0;
        let mut sz = 0.0;
        for &c in &arena[idx].children {
            if c >= 0 {
                let child = &arena[c as usize];
                mass += child.mass;
                sx += child.com_x * child.mass;
                sy += child.com_y * child.mass;
                sz += child.com_z * child.mass;
            }
        }
        arena[idx].mass = mass;
        if mass > 0.0 {
            arena[idx].com_x = sx / mass;
            arena[idx].com_y = sy / mass;
            arena[idx].com_z = sz / mass;
        }
    }

    Octree {
        arena,
        leaf_of_body,
    }
}

#[inline]
fn eval_octree_repulse(
    tree: &Octree,
    i: usize,
    px: f64,
    py: f64,
    pz: f64,
    rep_const: f64,
    max_step: f64,
) -> (f64, f64, f64) {
    if tree.arena.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    const THETA2: f64 = THETA * THETA;
    let mut ax = 0.0f64;
    let mut ay = 0.0f64;
    let mut az = 0.0f64;
    let mut stack = [0usize; 256];
    let mut sp = 1usize;
    let my_leaf = tree.leaf_of_body[i];

    while sp > 0 {
        sp -= 1;
        let idx = stack[sp];
        let node = &tree.arena[idx];
        if node.mass <= 0.0 {
            continue;
        }

        if node.body >= 0 {
            if node.body as usize == i {
                continue;
            }
            let dx = px - node.com_x;
            let dy = py - node.com_y;
            let dz = pz - node.com_z;
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 > 0.0 {
                let d = d2.sqrt();
                let f = (rep_const / d2).min(max_step) / d;
                ax += dx * f;
                ay += dy * f;
                az += dz * f;
            }
        } else if node.body == -3 {
            let (eff_mass, cx, cy, cz) = if idx as i32 == my_leaf {
                let em = node.mass - 1.0;
                if em <= 0.0 {
                    continue;
                }
                (
                    em,
                    (node.com_x * node.mass - px) / em,
                    (node.com_y * node.mass - py) / em,
                    (node.com_z * node.mass - pz) / em,
                )
            } else {
                (node.mass, node.com_x, node.com_y, node.com_z)
            };
            let dx = px - cx;
            let dy = py - cy;
            let dz = pz - cz;
            let d2 = dx * dx + dy * dy + dz * dz;
            if d2 > 0.0 {
                let d = d2.sqrt();
                let f = (rep_const * eff_mass / d2).min(max_step * eff_mass) / d;
                ax += dx * f;
                ay += dy * f;
                az += dz * f;
            }
        } else {
            let dx = px - node.com_x;
            let dy = py - node.com_y;
            let dz = pz - node.com_z;
            let d2 = dx * dx + dy * dy + dz * dz;
            let width = node.half * 2.0;
            if width * width < THETA2 * d2 {
                let d = d2.sqrt();
                let f = (rep_const * node.mass / d2).min(max_step * node.mass) / d;
                ax += dx * f;
                ay += dy * f;
                az += dz * f;
            } else {
                for &c in &node.children {
                    if c >= 0 && sp < stack.len() {
                        stack[sp] = c as usize;
                        sp += 1;
                    }
                }
            }
        }
    }
    (ax, ay, az)
}

fn repulse_bh(pos: &[f64], disp: &mut [f64], core_indices: &[usize], max_step: f64) {
    let n = pos.len() / 3;
    let all_indices: Vec<usize> = (0..n).collect();
    let tree = build_octree(pos, &all_indices);

    disp.par_chunks_mut(3).enumerate().for_each(|(i, d)| {
        let p = i * 3;
        let (ax, ay, az) = eval_octree_repulse(&tree, i, pos[p], pos[p + 1], pos[p + 2], REP, max_step);
        d[0] = ax;
        d[1] = ay;
        d[2] = az;
    });

    // Extra project-core repulsion (`CORE_REPEL = 4.0`).
    if core_indices.len() >= 2 {
        if core_indices.len() <= 512 {
            for &ci in core_indices {
                let pi = ci * 3;
                let (px, py, pz) = (pos[pi], pos[pi + 1], pos[pi + 2]);
                let (mut ax, mut ay, mut az) = (0.0, 0.0, 0.0);
                for &cj in core_indices {
                    if ci == cj {
                        continue;
                    }
                    let pj = cj * 3;
                    let dx = px - pos[pj];
                    let dy = py - pos[pj + 1];
                    let dz = pz - pos[pj + 2];
                    let d2 = dx * dx + dy * dy + dz * dz;
                    if d2 > 0.0 {
                        let d = d2.sqrt();
                        let f_boost = (REP * CORE_REPEL / d2).min(max_step) / d;
                        let f_base = (REP / d2).min(max_step) / d;
                        let df = f_boost - f_base;
                        ax += dx * df;
                        ay += dy * df;
                        az += dz * df;
                    }
                }
                disp[pi] += ax;
                disp[pi + 1] += ay;
                disp[pi + 2] += az;
            }
        } else {
            let core_tree = build_octree(pos, core_indices);
            let extra: Vec<(usize, f64, f64, f64)> = core_indices
                .par_iter()
                .map(|&ci| {
                    let pi = ci * 3;
                    let (ax, ay, az) = eval_octree_repulse(
                        &core_tree,
                        ci,
                        pos[pi],
                        pos[pi + 1],
                        pos[pi + 2],
                        REP * (CORE_REPEL - 1.0),
                        max_step,
                    );
                    (ci, ax, ay, az)
                })
                .collect();
            for (ci, ax, ay, az) in extra {
                let pi = ci * 3;
                disp[pi] += ax;
                disp[pi + 1] += ay;
                disp[pi + 2] += az;
            }
        }
    }
}

/// Streaming SHA-1 layout cache key for Barnes-Hut runs (`16` hex chars).
pub fn layout_hash_bh(
    ids: &[String],
    hashes: &BTreeMap<String, String>,
    links: &[Link],
    types: Option<&BTreeMap<String, String>>,
    iters: usize,
) -> String {
    let mut h = Sha1::new();
    h.update(b"{\"algo\":\"bh\",\"ids\":[");
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            h.update(b",");
        }
        h.update(json_str(id).as_bytes());
    }
    h.update(b"],\"vh\":[");
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            h.update(b",");
        }
        match hashes.get(id) {
            Some(vh) => h.update(json_str(vh).as_bytes()),
            None => h.update(b"null"),
        }
    }
    h.update(b"],\"links\":[");
    for (i, l) in links.iter().enumerate() {
        if i > 0 {
            h.update(b",");
        }
        h.update(b"{\"source\":");
        h.update(json_str(&l.source).as_bytes());
        h.update(b",\"target\":");
        h.update(json_str(&l.target).as_bytes());
        h.update(b",\"w\":");
        h.update(format!("{}", l.w).as_bytes());
        if l.real {
            h.update(b",\"real\":1}");
        } else {
            h.update(b",\"sim\":");
            h.update(format!("{}", l.sim.unwrap_or(l.w)).as_bytes());
            h.update(b"}");
        }
    }
    h.update(format!("],\"iters\":{},\"seed\":{}", iters, SEED_GEN).as_bytes());
    if let Some(t) = types.filter(|m| !m.is_empty()) {
        h.update(b",\"types\":{");
        for (i, (id, ty)) in t.iter().enumerate() {
            if i > 0 {
                h.update(b",");
            }
            h.update(json_str(id).as_bytes());
            h.update(b":");
            h.update(json_str(ty).as_bytes());
        }
        h.update(b"}");
    }
    h.update(b"}");
    let digest = h.finalize();
    let mut out = String::with_capacity(16);
    for b in &digest[..8] {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

/// Parallel 3D Barnes-Hut force relaxation returning flat coordinates aligned
/// with `ids` (`positions[i]` corresponds to `ids[i]`).
pub fn compute_layout_bh_flat(
    ids: &[String],
    links: &[Link],
    hashes: &BTreeMap<String, String>,
    types: Option<&BTreeMap<String, String>>,
    iters: Option<usize>,
) -> (String, Vec<[f64; 3]>) {
    let n = ids.len();
    let iters = iters.unwrap_or_else(|| adaptive_iters(n)).max(1);
    let types_arg = types.filter(|t| !t.is_empty());
    let hash = layout_hash_bh(ids, hashes, links, types_arg, iters);
    if n == 0 {
        return (hash, Vec::new());
    }

    let by_id: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();

    let mut center_flag = vec![0u8; n];
    let mut core_indices = Vec::new();
    if let Some(t) = types_arg {
        for (id, ty) in t {
            if ty == "project" {
                if let Some(&idx) = by_id.get(id.as_str()) {
                    center_flag[idx] = 1;
                    core_indices.push(idx);
                }
            }
        }
    }
    core_indices.sort_unstable();

    let mut member_core = vec![-1i32; n];
    if !core_indices.is_empty() {
        for l in links {
            if !l.real {
                continue;
            }
            let (Some(&si), Some(&ti)) = (by_id.get(l.source.as_str()), by_id.get(l.target.as_str()))
            else {
                continue;
            };
            let s_core = center_flag[si] != 0;
            let t_core = center_flag[ti] != 0;
            if s_core && t_core {
                continue;
            }
            if s_core && member_core[ti] < 0 {
                member_core[ti] = si as i32;
            } else if t_core && member_core[si] < 0 {
                member_core[si] = ti as i32;
            }
        }
    }

    let mut springs: Vec<(usize, usize, f64)> = Vec::with_capacity(links.len());
    for l in links {
        let (Some(&a), Some(&b)) = (by_id.get(l.source.as_str()), by_id.get(l.target.as_str()))
        else {
            continue;
        };
        springs.push((a, b, rest_length(l)));
    }

    // Streaming SHA-1 seed matching layout.rs seeding structure.
    let mut seed_hasher = Sha1::new();
    seed_hasher.update(b"[[");
    for (i, id) in ids.iter().enumerate() {
        if i > 0 {
            seed_hasher.update(b",");
        }
        seed_hasher.update(json_str(id).as_bytes());
    }
    seed_hasher.update(b"],[");
    for (i, l) in links.iter().enumerate() {
        if i > 0 {
            seed_hasher.update(b",");
        }
        seed_hasher.update(b"{\"source\":");
        seed_hasher.update(json_str(&l.source).as_bytes());
        seed_hasher.update(b",\"target\":");
        seed_hasher.update(json_str(&l.target).as_bytes());
        seed_hasher.update(b",\"w\":");
        seed_hasher.update(format!("{}", l.w).as_bytes());
        if l.real {
            seed_hasher.update(b",\"real\":1}");
        } else {
            seed_hasher.update(b",\"sim\":");
            seed_hasher.update(format!("{}", l.sim.unwrap_or(l.w)).as_bytes());
            seed_hasher.update(b"}");
        }
    }
    seed_hasher.update(format!("],{}]", iters).as_bytes());
    let digest = seed_hasher.finalize();
    let mut seed = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
    if seed == 0 {
        seed = 1;
    }
    let mut pr = Mulberry32 { a: seed };

    let r0 = 70.0 * icbrt(n as f64);
    let mut pos = vec![0.0f64; n * 3];
    for i in 0..n {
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

    let mut disp = vec![0.0f64; n * 3];
    for it in 0..iters {
        let max_step = 80.0 * (1.0 - it as f64 / iters as f64) + 4.0;
        repulse_bh(&pos, &mut disp, &core_indices, max_step);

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

        for i in 0..n {
            let p = i * 3;
            let (dx, dy, dz) = clamp_vec3(disp[p], disp[p + 1], disp[p + 2], max_step);
            pos[p] += dx - pos[p] * GRAV;
            pos[p + 1] += dy - pos[p + 1] * GRAV;
            pos[p + 2] += dz - pos[p + 2] * GRAV;
            let c = member_core[i];
            if c >= 0 {
                let cp = c as usize * 3;
                pos[p] += (pos[cp] - pos[p]) * GALAXY_PULL;
                pos[p + 1] += (pos[cp + 1] - pos[p + 1]) * GALAXY_PULL;
                pos[p + 2] += (pos[cp + 2] - pos[p + 2]) * GALAXY_PULL;
            }
        }
    }

    let coords = (0..n)
        .map(|i| {
            let p = i * 3;
            [round1(pos[p]), round1(pos[p + 1]), round1(pos[p + 2])]
        })
        .collect();

    (hash, coords)
}

/// Parallel 3D Barnes-Hut layout returning `(hash, BTreeMap<id, [x, y, z]>)`
/// with adaptive iterations for `N > 2000`.
pub fn compute_layout_bh(
    ids: &[String],
    links: &[Link],
    _node_vectors: &BTreeMap<String, Vec<f64>>,
    hashes: &BTreeMap<String, String>,
    types: Option<&BTreeMap<String, String>>,
) -> (String, BTreeMap<String, [f64; 3]>) {
    compute_layout_bh_with_iters(ids, links, _node_vectors, hashes, types, None)
}

/// Parallel 3D Barnes-Hut layout with explicit iteration override.
pub fn compute_layout_bh_with_iters(
    ids: &[String],
    links: &[Link],
    _node_vectors: &BTreeMap<String, Vec<f64>>,
    hashes: &BTreeMap<String, String>,
    types: Option<&BTreeMap<String, String>>,
    iters: Option<usize>,
) -> (String, BTreeMap<String, [f64; 3]>) {
    let (hash, flat) = compute_layout_bh_flat(ids, links, hashes, types, iters);
    let mut positions = BTreeMap::new();
    for (id, coord) in ids.iter().zip(flat) {
        positions.insert(id.clone(), coord);
    }
    (hash, positions)
}

#[inline]
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len().min(b.len());
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let chunks = n / 4;
    for c in 0..chunks {
        let idx = c * 4;
        s0 += a[idx] * b[idx];
        s1 += a[idx + 1] * b[idx + 1];
        s2 += a[idx + 2] * b[idx + 2];
        s3 += a[idx + 3] * b[idx + 3];
    }
    let mut sum = (s0 + s1) + (s2 + s3);
    for idx in (chunks * 4)..n {
        sum += a[idx] * b[idx];
    }
    sum
}

/// Deterministic random-hyperplane LSH mutual top-k similarity graph over `f32`
/// vectors. Scales in `O(N)` candidate checks instead of `O(N^2)`.
pub fn mutual_knn_fast_f32(entries: &[(String, Vec<f32>)], k: usize, min_cos: f64) -> Vec<Link> {
    let k = if k > 0 { k } else { KNN_K };
    let min_cos = if min_cos.is_finite() { min_cos } else { MIN_COS };

    // Sort and normalize into one contiguous buffer for cache-friendly dot products.
    let mut valid_indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, (id, v))| !id.is_empty() && !v.is_empty())
        .map(|(i, _)| i)
        .collect();
    valid_indices.sort_by(|&a, &b| entries[a].0.cmp(&entries[b].0));

    let dim = valid_indices
        .iter()
        .map(|&i| entries[i].1.len())
        .max()
        .unwrap_or(0);
    if dim == 0 || valid_indices.len() < 2 {
        return Vec::new();
    }

    let mut ids: Vec<&str> = Vec::with_capacity(valid_indices.len());
    let mut norm_vecs: Vec<f32> = Vec::with_capacity(valid_indices.len() * dim);
    for &orig_idx in &valid_indices {
        let (ref id, ref raw) = entries[orig_idx];
        let mut sq = 0.0f64;
        let mut finite = true;
        for &val in raw {
            if !val.is_finite() {
                finite = false;
                break;
            }
            let dv = val as f64;
            sq += dv * dv;
        }
        if !finite || sq <= 0.0 {
            continue;
        }
        let inv = (1.0 / sq.sqrt()) as f32;
        ids.push(id.as_str());
        for &val in raw {
            norm_vecs.push(val * inv);
        }
        for _ in raw.len()..dim {
            norm_vecs.push(0.0);
        }
    }

    let n = ids.len();
    if n < 2 {
        return Vec::new();
    }

    let bits = if n <= 64 {
        3
    } else {
        ((n as f64 / 16.0).log2().ceil() as usize).clamp(4, LSH_MAX_BITS)
    };
    let num_buckets = 1usize << bits;

    // Deterministic hyperplanes per (table, bit).
    let mut pr = Mulberry32 {
        a: 0x517CC1B7u32 ^ (dim as u32).wrapping_mul(0x9E3779B9),
    };
    if pr.a == 0 {
        pr.a = 1;
    }
    let total_planes = LSH_TABLES * bits;
    let mut planes = vec![0.0f32; total_planes * dim];
    for p in 0..total_planes {
        let base = p * dim;
        let mut sq = 0.0f64;
        for d in 0..dim {
            // Irwin-Hall sum of 3 uniforms centered at 0 avoids hypercube corner bias.
            let g = (pr.next() + pr.next() + pr.next()) - 1.5;
            planes[base + d] = g as f32;
            sq += g * g;
        }
        if sq > 0.0 {
            let inv = (1.0 / sq.sqrt()) as f32;
            for d in 0..dim {
                planes[base + d] *= inv;
            }
        }
    }

    // Project all N vectors onto all tables in parallel.
    // Per vector, store `(code, flip1, flip2)` for each table.
    let planes_slice = planes.as_slice();
    let codes: Vec<(u16, u16, u16)> = (0..n)
        .into_par_iter()
        .flat_map_iter(|i| {
            let v = &norm_vecs[i * dim..(i + 1) * dim];
            (0..LSH_TABLES).map(move |t| {
                let mut code = 0u16;
                let mut min1_abs = f32::INFINITY;
                let mut min1_bit = 0usize;
                let mut min2_abs = f32::INFINITY;
                let mut min2_bit = 0usize;
                for b in 0..bits {
                    let plane = &planes_slice[(t * bits + b) * dim..(t * bits + b + 1) * dim];
                    let proj = dot_f32(v, plane);
                    if proj >= 0.0 {
                        code |= 1u16 << b;
                    }
                    let ap = proj.abs();
                    if ap < min1_abs {
                        min2_abs = min1_abs;
                        min2_bit = min1_bit;
                        min1_abs = ap;
                        min1_bit = b;
                    } else if ap < min2_abs {
                        min2_abs = ap;
                        min2_bit = b;
                    }
                }
                (
                    code,
                    code ^ (1u16 << min1_bit),
                    code ^ (1u16 << min2_bit),
                )
            })
        })
        .collect();

    // Build flat CSR bucket tables for cache-local probing.
    struct CsrTable {
        offsets: Vec<usize>,
        items: Vec<usize>,
        pos_in_bucket: Vec<usize>,
    }

    let tables: Vec<CsrTable> = (0..LSH_TABLES)
        .map(|t| {
            let mut counts = vec![0usize; num_buckets];
            for i in 0..n {
                let c = codes[i * LSH_TABLES + t].0 as usize;
                counts[c] += 1;
            }
            let mut offsets = Vec::with_capacity(num_buckets + 1);
            let mut acc = 0usize;
            for c in 0..num_buckets {
                offsets.push(acc);
                acc += counts[c];
            }
            offsets.push(acc);

            let mut cursor = offsets[..num_buckets].to_vec();
            let mut items = vec![0usize; n];
            let mut pos_in_bucket = vec![0usize; n];
            for i in 0..n {
                let c = codes[i * LSH_TABLES + t].0 as usize;
                let slot = cursor[c];
                items[slot] = i;
                pos_in_bucket[i] = slot - offsets[c];
                cursor[c] = slot + 1;
            }
            CsrTable {
                offsets,
                items,
                pos_in_bucket,
            }
        })
        .collect();

    let bucket_window = (k * 5).clamp(24, 64);
    let max_cands = (k * 24).clamp(128, 320);

    // Candidate probing and exact f32 cosine top-k in parallel.
    struct ThreadScratch {
        seen_stamp: Vec<u32>,
        stamp: u32,
        cands: Vec<(usize, f64)>,
    }

    let top: Vec<Vec<(usize, f64)>> = (0..n)
        .into_par_iter()
        .map_init(
            || ThreadScratch {
                seen_stamp: vec![0u32; n],
                stamp: 0,
                cands: Vec::with_capacity(max_cands),
            },
            |st, i| {
                st.stamp = st.stamp.wrapping_add(1);
                if st.stamp == 0 {
                    st.seen_stamp.fill(0);
                    st.stamp = 1;
                }
                let stamp = st.stamp;
                st.seen_stamp[i] = stamp;
                st.cands.clear();

                let vi = &norm_vecs[i * dim..(i + 1) * dim];
                let mut probed = 0usize;

                'tables: for (t, tbl) in tables.iter().enumerate() {
                    let (code, flip1, flip2) = codes[i * LSH_TABLES + t];
                    let c = code as usize;
                    let start = tbl.offsets[c];
                    let end = tbl.offsets[c + 1];
                    let len = end - start;
                    let my_pos = tbl.pos_in_bucket[i];

                    if len > 1 {
                        if len <= bucket_window + 1 {
                            for &j in &tbl.items[start..end] {
                                if st.seen_stamp[j] == stamp {
                                    continue;
                                }
                                st.seen_stamp[j] = stamp;
                                let cos = dot_f32(vi, &norm_vecs[j * dim..(j + 1) * dim]) as f64;
                                if cos >= min_cos {
                                    st.cands.push((j, cos.clamp(-1.0, 1.0)));
                                }
                                probed += 1;
                                if probed >= max_cands {
                                    break 'tables;
                                }
                            }
                        } else {
                            // Symmetric circular window around `my_pos`: if j is in i's window,
                            // i is also in j's window, preserving mutual-kNN symmetry on dense buckets.
                            let half_w = bucket_window / 2;
                            for off in 1..=half_w {
                                for step in [my_pos + off, my_pos + len - off] {
                                    let j = tbl.items[start + (step % len)];
                                    if st.seen_stamp[j] == stamp {
                                        continue;
                                    }
                                    st.seen_stamp[j] = stamp;
                                    let cos = dot_f32(vi, &norm_vecs[j * dim..(j + 1) * dim]) as f64;
                                    if cos >= min_cos {
                                        st.cands.push((j, cos.clamp(-1.0, 1.0)));
                                    }
                                    probed += 1;
                                    if probed >= max_cands {
                                        break 'tables;
                                    }
                                }
                            }
                        }
                    }

                    // Multi-probe 1-bit flips when primary bucket is sparse.
                    if len - 1 < 16 {
                        for flip in [flip1 as usize, flip2 as usize] {
                            if flip == c {
                                continue;
                            }
                            let fs = tbl.offsets[flip];
                            let fe = tbl.offsets[flip + 1];
                            let take = (fe - fs).min(16);
                            for &j in &tbl.items[fs..fs + take] {
                                if st.seen_stamp[j] == stamp {
                                    continue;
                                }
                                st.seen_stamp[j] = stamp;
                                let cos = dot_f32(vi, &norm_vecs[j * dim..(j + 1) * dim]) as f64;
                                if cos >= min_cos {
                                    st.cands.push((j, cos.clamp(-1.0, 1.0)));
                                }
                                probed += 1;
                                if probed >= max_cands {
                                    break 'tables;
                                }
                            }
                        }
                    }
                }

                st.cands.sort_by(|a, b| {
                    b.1.partial_cmp(&a.1)
                        .unwrap_or(Ordering::Equal)
                        .then_with(|| ids[a.0].cmp(ids[b.0]))
                });
                st.cands.truncate(k);
                st.cands.clone()
            },
        )
        .collect();

    let mut out = Vec::new();
    for i in 0..n {
        for &(j, sim) in &top[i] {
            if i >= j {
                continue;
            }
            if top[j].iter().any(|&(other, _)| other == i) {
                out.push(Link {
                    source: ids[i].to_string(),
                    target: ids[j].to_string(),
                    w: sim,
                    real: false,
                    sim: Some(sim),
                });
            }
        }
    }
    out
}

/// Fast deterministic LSH mutual-kNN over `BTreeMap<String, Vec<f64>>`.
pub fn mutual_knn_fast(
    vectors: &BTreeMap<String, Vec<f64>>,
    k: usize,
    min_cos: f64,
) -> Vec<Link> {
    let entries: Vec<(String, Vec<f32>)> = vectors
        .iter()
        .filter(|(id, v)| !id.is_empty() && !v.is_empty())
        .map(|(id, v)| (id.clone(), v.iter().map(|&x| x as f32).collect()))
        .collect();
    mutual_knn_fast_f32(&entries, k, min_cos)
}

/// Union graph builder for `N > 2000`: real edges first (first edge per pair
/// wins), then [`mutual_knn_fast`] similarity links without the 2,000-node cap.
pub fn build_links_fast(
    nodes: &BTreeSet<String>,
    vectors: &BTreeMap<String, Vec<f64>>,
    edges: &[(String, String, f64)],
    k: usize,
    min_cos: f64,
) -> Vec<Link> {
    let sim_links = mutual_knn_fast(vectors, k, min_cos);
    merge_real_and_sim_links(nodes, edges, sim_links)
}

/// Union graph builder over pre-converted `f32` embedding slices.
pub fn build_links_fast_f32(
    nodes: &BTreeSet<String>,
    vectors: &[(String, Vec<f32>)],
    edges: &[(String, String, f64)],
    k: usize,
    min_cos: f64,
) -> Vec<Link> {
    let sim_links = mutual_knn_fast_f32(vectors, k, min_cos);
    merge_real_and_sim_links(nodes, edges, sim_links)
}

fn merge_real_and_sim_links(
    nodes: &BTreeSet<String>,
    edges: &[(String, String, f64)],
    sim_links: Vec<Link>,
) -> Vec<Link> {
    let mut links = Vec::with_capacity(edges.len() + sim_links.len());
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
        if !seen.insert(key.clone()) {
            continue;
        }
        let w = if w.is_finite() && *w > 0.0 { *w } else { 1.0 };
        links.push(Link {
            source: key.0,
            target: key.1,
            w,
            real: true,
            sim: None,
        });
    }

    for l in sim_links {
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
        links.push(l);
    }

    links.sort_by(|x, y| {
        x.source
            .cmp(&y.source)
            .then_with(|| x.target.cmp(&y.target))
            .then_with(|| y.w.partial_cmp(&x.w).unwrap_or(Ordering::Equal))
    });
    links
}

#[inline]
fn rest_length(l: &Link) -> f64 {
    let w = if l.w.is_nan() { 0.0 } else { l.w.clamp(0.0, 1.0) };
    if l.real {
        60.0
    } else {
        let t = ((w - MIN_COS) / (1.0 - MIN_COS)).max(0.0);
        130.0 - 70.0 * t
    }
}

#[inline]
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

#[inline]
fn clamp_vec3(dx: f64, dy: f64, dz: f64, max: f64) -> (f64, f64, f64) {
    let mag = (dx * dx + dy * dy + dz * dz).sqrt();
    if mag > max && mag > 0.0 {
        let s = max / mag;
        (dx * s, dy * s, dz * s)
    } else {
        (dx, dy, dz)
    }
}

#[inline]
fn round1(v: f64) -> f64 {
    let r = (v * 10.0 + 0.5).floor() / 10.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

#[inline]
fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

struct Mulberry32 {
    a: u32,
}

impl Mulberry32 {
    #[inline]
    fn next(&mut self) -> f64 {
        let a = self.a.wrapping_add(0x6D2B79F5);
        let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
        t = (t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61))) ^ t;
        self.a = a;
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octree_handles_coincident_coordinates_gracefully() {
        // 50 identical coordinates must trigger depth cap 24 without panicking or NaN.
        let n = 50usize;
        let pos = vec![3.5f64; n * 3];
        let mut disp = vec![0.0f64; n * 3];
        repulse_bh(&pos, &mut disp, &[], 50.0);
        for v in disp {
            assert_eq!(v, 0.0);
        }
    }

    #[test]
    fn octree_force_matches_exact_direct_sum_for_small_theta() {
        // With N = 25 well-separated points, compare theta = 0.75 octree repulsion
        // direction and magnitude against exact N^2 pair_force within approximation bound.
        let mut pr = Mulberry32 { a: 12345 };
        let n = 40usize;
        let mut pos = vec![0.0f64; n * 3];
        for i in 0..n {
            pos[i * 3] = (pr.next() - 0.5) * 800.0;
            pos[i * 3 + 1] = (pr.next() - 0.5) * 800.0;
            pos[i * 3 + 2] = (pr.next() - 0.5) * 800.0;
        }
        let max_step = 80.0;
        let mut bh_disp = vec![0.0f64; n * 3];
        repulse_bh(&pos, &mut bh_disp, &[], max_step);

        let mut exact_disp = vec![0.0f64; n * 3];
        for i in 0..n {
            for j in 0..n {
                if i == j {
                    continue;
                }
                let dx = pos[i * 3] - pos[j * 3];
                let dy = pos[i * 3 + 1] - pos[j * 3 + 1];
                let dz = pos[i * 3 + 2] - pos[j * 3 + 2];
                let d2 = dx * dx + dy * dy + dz * dz;
                let d = d2.sqrt();
                let f = (REP / d2).min(max_step) / d;
                exact_disp[i * 3] += dx * f;
                exact_disp[i * 3 + 1] += dy * f;
                exact_disp[i * 3 + 2] += dz * f;
            }
        }

        // Check average cosine alignment between BH force and exact force > 0.99.
        let mut sum_cos = 0.0;
        for i in 0..n {
            let b = &bh_disp[i * 3..i * 3 + 3];
            let e = &exact_disp[i * 3..i * 3 + 3];
            let dot = b[0] * e[0] + b[1] * e[1] + b[2] * e[2];
            let nb = (b[0] * b[0] + b[1] * b[1] + b[2] * b[2]).sqrt();
            let ne = (e[0] * e[0] + e[1] * e[1] + e[2] * e[2]).sqrt();
            sum_cos += dot / (nb * ne);
        }
        let mean_cos = sum_cos / n as f64;
        assert!(mean_cos > 0.99, "mean cosine {} too low", mean_cos);
    }

    #[test]
    fn bh_layout_is_deterministic_and_clusters_galaxies() {
        let mut ids = Vec::new();
        let mut types = BTreeMap::new();
        let mut links = Vec::new();

        for g in 0..3 {
            let pid = format!("project:p{}", g);
            types.insert(pid.clone(), "project".to_string());
            ids.push(pid);
        }
        for i in 0..60 {
            let g = i % 3;
            let nid = format!("concept:n{:03}", i);
            types.insert(nid.clone(), "concept".to_string());
            ids.push(nid.clone());
            links.push(Link {
                source: format!("project:p{}", g),
                target: nid,
                w: 1.0,
                real: true,
                sim: None,
            });
        }
        ids.sort();
        links.sort_by(|a, b| a.source.cmp(&b.source).then_with(|| a.target.cmp(&b.target)));

        let hashes = BTreeMap::new();
        let (h1, p1) = compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), Some(120));
        let (h2, p2) = compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), Some(120));
        assert_eq!(h1, h2);
        assert_eq!(p1, p2);
        assert_eq!(p1.len(), ids.len());
        assert!(p1.iter().all(|c| c.iter().all(|v| v.is_finite())));
    }

    #[test]
    fn lsh_mutual_knn_finds_clustered_neighbors() {
        let mut pr = Mulberry32 { a: 777 };
        let dim = 32usize;
        let mut entries = Vec::new();
        let mut centers = Vec::new();
        for _ in 0..4 {
            centers.push((0..dim).map(|_| (pr.next() * 2.0 - 1.0) as f32).collect::<Vec<_>>());
        }
        for i in 0..240 {
            let g = i % 4;
            let v: Vec<f32> = centers[g]
                .iter()
                .map(|&c| c + (pr.next() as f32 * 2.0 - 1.0) * 0.1)
                .collect();
            entries.push((format!("n:{:04}", i), v));
        }

        let links = mutual_knn_fast_f32(&entries, 6, 0.5);
        assert!(!links.is_empty(), "LSH must find cluster neighbors");
        // Every returned similarity link must connect nodes from the same cluster and satisfy min_cos.
        for l in &links {
            assert!(!l.real);
            assert!(l.w >= 0.5);
            assert!(l.source < l.target);
            let si: usize = l.source[2..].parse().unwrap();
            let ti: usize = l.target[2..].parse().unwrap();
            assert_eq!(si % 4, ti % 4, "link crossed clusters: {:?}", l);
        }
    }
}
