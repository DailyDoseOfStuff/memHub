use core::cell::UnsafeCell;
use core::f32::consts::TAU;
use std::collections::BTreeMap;

pub const STRIDE: usize = 9;
pub const KIND_DUST: f32 = 8.0;
pub const KIND_CLOUD: f32 = 9.0;
const FOV: f32 = 0.82;
const REGIONS: usize = 16;
const ARMS: usize = 4;
const TOP_LABELS: usize = 10;
const NEIGHBOR_LABELS: usize = 6;
const EDGE_DRAW_CAP: usize = 40_000;

pub const DIRTY_VERTS: u32 = 1;
pub const DIRTY_LINES: u32 = 2;
pub const DIRTY_SEL: u32 = 4;
const MAX_PULSES: usize = 256;
const MAX_FLASHES: usize = 128;
const TRAIL_HALFLIFE_MS: f32 = 90_000.0;
const TRAIL_MAX_AGE_MS: f64 = 420_000.0;
const TRAIL_MIN: f32 = 0.03;
const MAX_ANIMS: usize = 64;
const ANIM_HOP_MS: f64 = 420.0;
const ANIM_BURST_MS: f64 = 900.0;
const ANIM_HOLD_MS: f64 = 2000.0;
const ANIM_FADE_MS: f64 = 300.0;

/// One agent event's path animation. Every event owns its own clock and color,
/// so paths from all agents animate side by side. Sequential paths carry one
/// wave comet per edge; burst paths (one node with no edges) run all edges at
/// once. After the wave completes, comets keep lapping and the path keeps
/// pulsing for a hold period, then fades out.
#[derive(Clone)]
pub struct PathAnim {
    nodes: Vec<u32>,
    edges: Vec<(u32, u32)>,
    hue: u8,
    born: f64,
    hop_ms: f64,
    travel_ms: f64,
    hold_ms: f64,
}

#[derive(Clone, Copy)]
struct EdgePulse {
    u: u32,
    v: u32,
    born: f64,
    dur: f64,
    hue: u8,
}

#[derive(Clone, Copy)]
struct NodeFlash {
    i: u32,
    born: f64,
    dur: f64,
    hue: u8,
}

const PULSE_PAL: [[f32; 3]; 12] = [
    [0.13, 0.83, 0.93], // #22d3ee
    [0.24, 1.0, 0.56],  // #3dff8f
    [1.0, 0.71, 0.28],  // #ffb547
    [1.0, 0.31, 0.48],  // #ff4f7a
    [0.65, 0.55, 0.98], // #a78bfa
    [0.96, 0.45, 0.71], // #f472b6
    [0.38, 0.65, 0.98], // #60a5fa
    [0.98, 0.80, 0.08], // #facc15
    [0.18, 0.83, 0.75], // #2dd4bf
    [0.98, 0.57, 0.24], // #fb923c
    [0.75, 0.52, 0.99], // #c084fc
    [0.97, 0.44, 0.44], // #f87171
];

fn pulse_rgb(hue: u8) -> [f32; 3] {
    PULSE_PAL[(hue as usize) % PULSE_PAL.len()]
}

#[derive(Default)]
pub struct Cam {
    yaw: f32,
    pitch: f32,
    dist: f32,
    target: [f32; 3],
    goal_pitch: f32,
    goal_dist: f32,
    goal_target: [f32; 3],
    vyaw: f32,
    vpitch: f32,
    pitch_lock: bool,
    spin: bool,
    idle: f32,
}

#[derive(Default)]
pub struct State {
    pub n: usize,
    pub m: usize,
    pub deg: Vec<u32>,
    pub comm: Vec<u32>,
    pub ncomm: usize,
    pub off: Vec<u32>,
    pub adj: Vec<u32>,
    pub verts: Vec<f32>,
    pub lines: Vec<u32>,
    pub node_lines: usize,
    pub mesh_lines: usize,
    pub sel_lines: Vec<u32>,
    pub labels: Vec<f32>,
    pub uni: [f32; 24],
    top: Vec<u32>,
    near: Vec<u32>,
    vp: [f32; 16],
    cam: Cam,
    pub morph: f32,
    pub morph_goal: f32,
    pub hover: i32,
    pub sel: i32,
    px: f32,
    py: f32,
    inside: bool,
    pmoved: bool,
    drag: u8,
    lastx: f32,
    lasty: f32,
    travel: f32,
    w: f32,
    h: f32,
    pub last_t: f64,
    tick: u32,
    pub dirty: u32,
    pub orphans: u32,
    pub maxdeg: u32,
    pub points: usize,
    edge_pulses: Vec<EdgePulse>,
    node_flashes: Vec<NodeFlash>,
    path_anims: Vec<PathAnim>,
    id_map: BTreeMap<String, u32>,
    ids_sig: u32,
    heat: Vec<f32>,
    heat_hue: Vec<u8>,
    heat_born: Vec<f64>,
    heat_until: f64,
    pub pulse_line_verts: Vec<f32>,
    pub pulse_pt_verts: Vec<f32>,
}

struct Global(UnsafeCell<Option<State>>);
unsafe impl Sync for Global {}
static GLOBAL: Global = Global(UnsafeCell::new(None));

fn st() -> &'static mut State {
    unsafe { (*GLOBAL.0.get()).get_or_insert_with(State::new) }
}

fn fnv(b: &[u8]) -> u32 {
    let mut h = 0x811c9dc5u32;
    for &c in b {
        h ^= c as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

fn mix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

fn rf(s: u32, k: u32) -> f32 {
    (mix(s ^ k.wrapping_mul(0x9e37_79b9)) >> 8) as f32 * (1.0 / 16_777_216.0)
}

fn gauss(s: u32, k: u32) -> f32 {
    (rf(s, k) + rf(s, k + 1) + rf(s, k + 2) + rf(s, k + 3) - 2.0) * 1.732
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / l, v[1] / l, v[2] / l]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub fn brain(d: [f32; 3]) -> [f32; 3] {
    let (x, y, z) = (d[0], d[1], d[2]);
    let (rx, ry, rz) = (0.74f32, 0.6f32, 0.98f32);
    let k = ((x / rx).powi(2) + (y / ry).powi(2) + (z / rz).powi(2)).sqrt().max(1e-6);
    let g = 1.0
        + 0.034 * (x * 11.0 + 1.3).sin() * (y * 9.0 + 0.4).sin() * (z * 10.0).cos()
        + 0.018 * (x * 23.0).sin() * (z * 19.0 + y * 7.0).cos();
    let r = g / k;
    let px = x * r;
    let mut py = y * r;
    let pz = z * r;
    if py > 0.0 {
        py -= 0.09 * (-(px / 0.07).powi(2)).exp() * (py / 0.6).min(1.0);
    }
    if py < -0.2 {
        py = -0.2 + (py + 0.2) * 0.55;
    }
    if py < 0.05 && pz > -0.15 && pz < 0.55 {
        let bulge = (1.0 - ((pz - 0.2) / 0.36).powi(2)).max(0.0) * 0.05;
        py -= bulge;
    }
    [px, py + 0.1, pz]
}

fn persp(aspect: f32) -> [f32; 16] {
    let f = 1.0 / (FOV * 0.5).tan();
    let (near, far) = (0.02f32, 60.0f32);
    [
        f / aspect, 0.0, 0.0, 0.0,
        0.0, f, 0.0, 0.0,
        0.0, 0.0, (far + near) / (near - far), -1.0,
        0.0, 0.0, 2.0 * far * near / (near - far), 0.0,
    ]
}

fn look(eye: [f32; 3], at: [f32; 3]) -> [f32; 16] {
    let z = norm([eye[0] - at[0], eye[1] - at[1], eye[2] - at[2]]);
    let x = norm(cross([0.0, 1.0, 0.0], z));
    let y = cross(z, x);
    [
        x[0], y[0], z[0], 0.0,
        x[1], y[1], z[1], 0.0,
        x[2], y[2], z[2], 0.0,
        -dot(x, eye), -dot(y, eye), -dot(z, eye), 1.0,
    ]
}

fn mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut r = [0f32; 16];
    for c in 0..4 {
        for row in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                s += a[k * 4 + row] * b[c * 4 + k];
            }
            r[c * 4 + row] = s;
        }
    }
    r
}

fn fib(i: usize, count: usize) -> [f32; 3] {
    let y = 1.0 - (i as f32 + 0.5) * 2.0 / count as f32;
    let r = (1.0 - y * y).max(0.0).sqrt();
    let a = i as f32 * 2.399_963;
    [a.cos() * r, y, a.sin() * r]
}

fn region_dirs() -> Vec<[f32; 3]> {
    let mut total = REGIONS;
    loop {
        let out: Vec<[f32; 3]> = (0..total).map(|i| fib(i, total)).filter(|d| d[1] > -0.35).collect();
        if out.len() >= REGIONS {
            let step = out.len() as f32 / REGIONS as f32;
            return (0..REGIONS).map(|k| out[(k as f32 * step) as usize]).collect();
        }
        total += 1;
    }
}

impl State {
    pub fn new() -> State {
        let mut s = State {
            hover: -1,
            sel: -1,
            w: 1.0,
            h: 1.0,
            ..Default::default()
        };
        s.cam = Cam {
            yaw: 0.7,
            pitch: 0.2,
            dist: 3.4,
            goal_pitch: 0.2,
            goal_dist: 3.0,
            pitch_lock: true,
            spin: true,
            idle: 10.0,
            ..Default::default()
        };
        s
    }

    fn push(&mut self, a: [f32; 3], b: [f32; 3], size: f32, seed: f32, kind: f32) {
        self.verts.extend_from_slice(&[a[0], a[1], a[2], b[0], b[1], b[2], size, seed, kind]);
    }

    pub fn build(&mut self, types: &[u8], edges: &[u32], ids: &[u8]) -> usize {
        let n = types.len();
        self.n = n;
        let sig = fnv(ids);
        if sig != self.ids_sig {
            self.ids_sig = sig;
            self.heat.clear();
            self.heat_hue.clear();
            self.heat_born.clear();
            self.heat_until = 0.0;
        }
        self.heat.resize(n, 0.0);
        self.heat_hue.resize(n, 0);
        self.heat_born.resize(n, 0.0);
        let mut hash: Vec<u32> = Vec::with_capacity(n);
        self.id_map.clear();
        for part in ids.split(|&c| c == b'\n') {
            if hash.len() == n {
                break;
            }
            if let Ok(id) = core::str::from_utf8(part) {
                if !id.is_empty() {
                    self.id_map.entry(id.to_string()).or_insert(hash.len() as u32);
                }
            }
            hash.push(fnv(part));
        }
        while hash.len() < n {
            hash.push(mix(hash.len() as u32 + 7));
        }

        let mut deg = vec![0u32; n];
        let mut pairs: Vec<u32> = Vec::with_capacity(edges.len());
        for e in edges.chunks_exact(2) {
            let (a, b) = (e[0] as usize, e[1] as usize);
            if a < n && b < n && a != b {
                deg[a] += 1;
                deg[b] += 1;
                pairs.push(e[0]);
                pairs.push(e[1]);
            }
        }
        self.m = pairs.len() / 2;
        let mut off = vec![0u32; n + 1];
        for i in 0..n {
            off[i + 1] = off[i] + deg[i];
        }
        let mut fill = off.clone();
        let mut adj = vec![0u32; pairs.len()];
        for e in pairs.chunks_exact(2) {
            let (a, b) = (e[0] as usize, e[1] as usize);
            adj[fill[a] as usize] = e[1];
            fill[a] += 1;
            adj[fill[b] as usize] = e[0];
            fill[b] += 1;
        }

        let hub_cut = ((n as f32).sqrt() * 4.0).max(24.0) as u32;
        let mut lab: Vec<u32> = (0..n as u32).collect();
        let mut scratch: Vec<u32> = Vec::new();
        for _ in 0..10 {
            let mut changed = 0usize;
            for i in 0..n {
                let (a, b) = (off[i] as usize, off[i + 1] as usize);
                if a == b {
                    continue;
                }
                scratch.clear();
                for &j in &adj[a..b] {
                    if deg[j as usize] <= hub_cut || deg[i] > hub_cut {
                        scratch.push(lab[j as usize]);
                    }
                }
                if scratch.is_empty() {
                    continue;
                }
                scratch.sort_unstable();
                let mut best = lab[i];
                let mut best_c = 0usize;
                let mut k = 0;
                while k < scratch.len() {
                    let v = scratch[k];
                    let mut e = k;
                    while e < scratch.len() && scratch[e] == v {
                        e += 1;
                    }
                    let c = e - k;
                    if c > best_c || (c == best_c && v == lab[i]) {
                        best = v;
                        best_c = c;
                    }
                    k = e;
                }
                if best != lab[i] {
                    lab[i] = best;
                    changed += 1;
                }
            }
            if changed == 0 {
                break;
            }
        }

        let mut size_of = vec![0u32; n];
        for &l in &lab {
            size_of[l as usize] += 1;
        }
        let mut labels: Vec<u32> = (0..n as u32).filter(|&l| size_of[l as usize] > 0).collect();
        labels.sort_unstable_by(|&a, &b| size_of[b as usize].cmp(&size_of[a as usize]).then(a.cmp(&b)));
        let mut rank = vec![0u32; n];
        for (r, &l) in labels.iter().enumerate() {
            rank[l as usize] = r as u32;
        }
        let comm: Vec<u32> = lab.iter().map(|&l| rank[l as usize]).collect();
        self.ncomm = labels.len();

        let mut members: Vec<Vec<u32>> = vec![Vec::new(); self.ncomm];
        for i in 0..n {
            members[comm[i] as usize].push(i as u32);
        }
        let mut seen = vec![false; n];
        let mut order: Vec<u32> = Vec::with_capacity(n);
        let mut queue: Vec<u32> = Vec::new();
        let mut slot_of = vec![0u32; n];
        let mut slot_t = vec![0f32; n];
        let mut slot_rank = vec![0u32; n];
        let mut cursor = 0usize;
        for (c, mem) in members.iter().enumerate() {
            let size = mem.len();
            let k = ((size * REGIONS + n / 2) / n.max(1)).clamp(1, REGIONS);
            let start = cursor;
            cursor += k;
            let mut by_deg = mem.clone();
            by_deg.sort_unstable_by(|&a, &b| deg[b as usize].cmp(&deg[a as usize]).then(a.cmp(&b)));
            order.clear();
            for &root in &by_deg {
                if seen[root as usize] {
                    continue;
                }
                queue.clear();
                queue.push(root);
                seen[root as usize] = true;
                let mut h = 0;
                while h < queue.len() {
                    let u = queue[h] as usize;
                    h += 1;
                    order.push(u as u32);
                    for &v in &adj[off[u] as usize..off[u + 1] as usize] {
                        if !seen[v as usize] && comm[v as usize] as usize == c {
                            seen[v as usize] = true;
                            queue.push(v);
                        }
                    }
                }
            }
            for (r, &u) in order.iter().enumerate() {
                let sub = r * k / size;
                let lo = sub * size / k;
                let hi = ((sub + 1) * size / k).max(lo + 1);
                let u = u as usize;
                slot_of[u] = ((start + sub) % REGIONS) as u32;
                slot_rank[u] = (r - lo) as u32;
                slot_t[u] = (r - lo) as f32 / (hi - lo) as f32;
            }
        }

        let mut maxdeg = 0u32;
        let mut hub = 0usize;
        let mut orphans = 0u32;
        for i in 0..n {
            if deg[i] > maxdeg {
                maxdeg = deg[i];
                hub = i;
            }
            if deg[i] == 0 {
                orphans += 1;
            }
        }
        self.maxdeg = maxdeg;
        self.orphans = orphans;

        let dens = (1500.0 / n.max(1) as f32).sqrt().clamp(0.32, 1.0);
        let dirs = region_dirs();
        self.verts.clear();
        self.verts.reserve((n + 24_000) * STRIDE);
        for i in 0..n {
            let s = hash[i];
            let slot = slot_of[i] as usize;
            let t = slot_t[i];
            let c = dirs[slot];
            let u = norm(cross(if c[1].abs() > 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] }, c));
            let v = cross(c, u);
            let ang = slot_rank[i] as f32 * 2.399_963 + rf(s, 1) * 0.6;
            let rad = 0.44 * t.sqrt();
            let d = norm([
                c[0] + (u[0] * ang.cos() + v[0] * ang.sin()) * rad,
                c[1] + (u[1] * ang.cos() + v[1] * ang.sin()) * rad,
                c[2] + (u[2] * ang.cos() + v[2] * ang.sin()) * rad,
            ]);
            let p = brain(d);
            let lift = 1.035 + 0.035 * rf(s, 2);
            let a = [p[0] * lift, (p[1] - 0.1) * lift + 0.1, p[2] * lift];

            let b = if i == hub {
                [0.0, 0.0, 0.0]
            } else {
                let arm = slot % ARMS;
                let band = (slot / ARMS) as f32;
                let r = 0.22 + (band + t) * 0.42 + gauss(s, 3) * 0.04;
                let th = arm as f32 * TAU / ARMS as f32 + r * 1.9 + gauss(s, 8) * 0.14 * (0.4 + r * 0.4);
                [r * th.cos(), gauss(s, 12) * 0.022 * (1.8 - r * 0.6).max(0.3), r * th.sin()]
            };
            let lg = ((1 + deg[i]) as f32).log2();
            let size = if i == hub { 0.05 } else { (0.011 + 0.0055 * lg).min(0.042) * dens };
            self.push(a, b, size, rf(s, 20), types[i].min(7) as f32);
        }

        let mut lines: Vec<u32> = pairs;
        if lines.len() > EDGE_DRAW_CAP * 2 {
            let mut idx: Vec<u32> = (0..(lines.len() / 2) as u32).collect();
            let score = |e: u32| deg[lines[e as usize * 2] as usize] + deg[lines[e as usize * 2 + 1] as usize];
            idx.select_nth_unstable_by(EDGE_DRAW_CAP, |&a, &b| score(b).cmp(&score(a)).then(a.cmp(&b)));
            idx.truncate(EDGE_DRAW_CAP);
            idx.sort_unstable();
            lines = idx.iter().flat_map(|&e| [lines[e as usize * 2], lines[e as usize * 2 + 1]]).collect();
        }
        self.node_lines = lines.len();

        let mut seed = 0x51u32;
        let mut ring = |st: &mut State, lines: &mut Vec<u32>, pts: &[([f32; 3], f32)]| {
            let base = (st.verts.len() / STRIDE) as u32;
            let cnt = pts.len() as u32;
            for (k, &(a, sz)) in pts.iter().enumerate() {
                seed = seed.wrapping_add(1);
                let s = mix(seed);
                let b = galaxy_dust(s);
                st.push(a, b, sz + rf(s, 4) * 0.003, rf(s, 5), KIND_DUST);
                lines.push(base + k as u32);
                lines.push(base + ((k as u32 + 1) % cnt));
            }
        };

        let rings = 150usize;
        let mut buf: Vec<([f32; 3], f32)> = Vec::new();
        for r in 0..rings {
            let zt = -((r as f32 + 0.5) / rings as f32 * core::f32::consts::PI).cos();
            let sr = (1.0 - zt * zt).max(0.0).sqrt();
            let cnt = 8 + (150.0 * sr) as usize;
            buf.clear();
            for k in 0..cnt {
                let a = k as f32 / cnt as f32 * TAU + r as f32 * 0.37;
                buf.push((brain(norm([a.cos() * sr, a.sin() * sr, zt])), 0.0042));
            }
            ring(self, &mut lines, &buf);
        }
        let cb = [0.0f32, -0.26, -0.6];
        for r in 0..36 {
            let yy = -1.0 + (r as f32 + 0.5) * 2.0 / 36.0;
            let sr = (1.0 - yy * yy).max(0.0).sqrt();
            let cnt = 8 + (72.0 * sr) as usize;
            buf.clear();
            for k in 0..cnt {
                let a = k as f32 / cnt as f32 * TAU;
                let wob = 1.0 + 0.04 * (a * 7.0 + r as f32).sin();
                buf.push(([cb[0] + a.cos() * sr * 0.4 * wob, cb[1] + yy * 0.16, cb[2] + a.sin() * sr * 0.25 * wob], 0.0038));
            }
            ring(self, &mut lines, &buf);
        }
        for r in 0..26 {
            let yy = -0.2 - r as f32 * 0.024;
            let rad = 0.1 - r as f32 * 0.0012;
            buf.clear();
            for k in 0..22 {
                let a = k as f32 / 22.0 * TAU;
                buf.push(([a.cos() * rad, yy, -0.28 + (yy + 0.2) * 0.35 + a.sin() * rad * 0.8], 0.0036));
            }
            ring(self, &mut lines, &buf);
        }
        self.mesh_lines = lines.len() - self.node_lines;

        for k in 0..1800u32 {
            let s = mix(0xabc0_0000 ^ k);
            let d = norm([gauss(s, 1), gauss(s, 5), gauss(s, 9)]);
            let p = brain(d);
            let f = rf(s, 13).powf(0.33) * 0.9;
            self.push([p[0] * f, (p[1] - 0.1) * f + 0.1, p[2] * f], galaxy_dust(mix(s)), 0.003, rf(s, 14), KIND_DUST);
        }
        for k in 0..360u32 {
            let s = mix(0xc10d_0000 ^ k);
            let arm = (k as usize % ARMS) as f32;
            let r = 0.25 + 1.55 * rf(s, 1);
            let th = arm * TAU / ARMS as f32 + r * 1.9 + gauss(s, 2) * 0.3;
            let b = [r * th.cos(), gauss(s, 6) * 0.05, r * th.sin()];
            self.push([b[0] * 0.25, b[1], b[2] * 0.25], b, 0.32 + 0.4 * rf(s, 10), rf(s, 11), KIND_CLOUD);
        }

        self.points = self.verts.len() / STRIDE;
        self.lines = lines;
        self.deg = deg;
        self.comm = comm;
        self.off = off;
        self.adj = adj;
        let mut top: Vec<u32> = (0..n as u32).collect();
        top.sort_unstable_by(|&a, &b| self.deg[b as usize].cmp(&self.deg[a as usize]).then(a.cmp(&b)));
        top.truncate(TOP_LABELS);
        self.top = top;
        if self.sel >= n as i32 {
            self.sel = -1;
        }
        if self.hover >= n as i32 {
            self.hover = -1;
        }
        let sel = self.sel;
        self.select(sel);
        self.dirty |= DIRTY_VERTS | DIRTY_LINES;
        self.points
    }

    pub fn node_pos(&self, i: usize) -> [f32; 3] {
        let o = i * STRIDE;
        let v = &self.verts[o..o + 6];
        let m = self.morph;
        [v[0] + (v[3] - v[0]) * m, v[1] + (v[4] - v[1]) * m, v[2] + (v[5] - v[2]) * m]
    }

    fn project(&self, p: [f32; 3]) -> Option<(f32, f32, f32)> {
        let m = &self.vp;
        let cx = m[0] * p[0] + m[4] * p[1] + m[8] * p[2] + m[12];
        let cy = m[1] * p[0] + m[5] * p[1] + m[9] * p[2] + m[13];
        let cw = m[3] * p[0] + m[7] * p[1] + m[11] * p[2] + m[15];
        if cw <= 0.02 {
            return None;
        }
        Some(((cx / cw * 0.5 + 0.5) * self.w, (0.5 - cy / cw * 0.5) * self.h, cw))
    }

    pub fn pick(&self, x: f32, y: f32) -> i32 {
        let mut best = -1i32;
        let mut best_d = f32::MAX;
        let px_scale = self.h / (2.0 * (FOV * 0.5).tan());
        for i in 0..self.n {
            if let Some((sx, sy, w)) = self.project(self.node_pos(i)) {
                let r = (self.verts[i * STRIDE + 6] * px_scale / w * 0.5).max(6.0) + 4.0;
                let d = (sx - x).powi(2) + (sy - y).powi(2);
                if d < r * r {
                    let score = d + w * 40.0;
                    if score < best_d {
                        best_d = score;
                        best = i as i32;
                    }
                }
            }
        }
        best
    }

    pub fn select(&mut self, i: i32) {
        self.sel = if i >= 0 && (i as usize) < self.n { i } else { -1 };
        self.sel_lines.clear();
        self.near.clear();
        if self.sel >= 0 {
            let u = self.sel as usize;
            let nb = &self.adj[self.off[u] as usize..self.off[u + 1] as usize];
            for &v in nb {
                self.sel_lines.push(u as u32);
                self.sel_lines.push(v);
            }
            let mut by: Vec<u32> = nb.to_vec();
            by.sort_unstable_by(|&a, &b| self.deg[b as usize].cmp(&self.deg[a as usize]));
            by.dedup();
            by.truncate(NEIGHBOR_LABELS);
            self.near = by;
        }
        self.dirty |= DIRTY_SEL;
    }

    pub fn set_mode(&mut self, m: f32) {
        self.morph_goal = m.clamp(0.0, 1.0);
        self.cam.goal_pitch = if m > 0.5 { 0.6 } else { 0.2 };
        self.cam.goal_dist = if m > 0.5 { 4.1 } else { 3.0 };
        self.cam.goal_target = [0.0; 3];
        self.cam.pitch_lock = true;
    }

    pub fn focus(&mut self, i: i32) {
        if i < 0 || i as usize >= self.n {
            return;
        }
        let p = self.node_pos(i as usize);
        self.cam.goal_target = p;
        self.cam.goal_dist = 1.5;
        self.cam.idle = 0.0;
    }

    pub fn reset(&mut self) {
        let m = self.morph_goal;
        self.set_mode(m);
        self.select(-1);
    }

    pub fn frame(&mut self, t: f64, w: f32, h: f32, dpr: f32) -> u32 {
        let dt = if self.last_t == 0.0 { 0.016 } else { ((t - self.last_t) / 1000.0).clamp(0.0, 0.1) as f32 };
        self.last_t = t;
        self.w = w.max(1.0);
        self.h = h.max(1.0);
        self.tick = self.tick.wrapping_add(1);
        let c = &mut self.cam;
        c.idle += dt;
        let k = 1.0 - (-dt * 3.2).exp();
        self.morph += (self.morph_goal - self.morph) * (1.0 - (-dt * 2.4).exp());
        if (self.morph - self.morph_goal).abs() < 1e-4 {
            self.morph = self.morph_goal;
        }
        if self.drag == 0 {
            c.yaw += c.vyaw * dt;
            c.pitch += c.vpitch * dt;
            let damp = (-dt * 3.5).exp();
            c.vyaw *= damp;
            c.vpitch *= damp;
            if c.spin && c.idle > 2.5 {
                c.yaw += dt * 0.11;
            }
            if c.pitch_lock {
                c.pitch += (c.goal_pitch - c.pitch) * k;
            }
        }
        c.pitch = c.pitch.clamp(-1.45, 1.45);
        c.dist += (c.goal_dist - c.dist) * k;
        for a in 0..3 {
            c.target[a] += (c.goal_target[a] - c.target[a]) * k;
        }
        let eye = [
            c.target[0] + c.dist * c.pitch.cos() * c.yaw.sin(),
            c.target[1] + c.dist * c.pitch.sin(),
            c.target[2] + c.dist * c.pitch.cos() * c.yaw.cos(),
        ];
        let target = c.target;
        let dist = c.dist;
        self.vp = mul(&persp(self.w / self.h), &look(eye, target));
        self.uni[..16].copy_from_slice(&self.vp);
        self.uni[16] = (t / 1000.0 % 10_000.0) as f32;
        self.uni[17] = self.morph;
        self.uni[18] = self.h * dpr / (2.0 * (FOV * 0.5).tan());
        self.uni[19] = self.sel as f32;
        self.uni[20] = self.hover as f32;
        self.uni[21] = dpr;
        self.uni[22] = (0.16 / ((self.m.max(1) as f32) / 400.0).powf(0.65)).clamp(0.006, 0.16);
        self.uni[23] = (2500.0 / self.n.max(1) as f32).sqrt().clamp(0.3, 1.0);

        if self.inside && self.drag == 0 && (self.pmoved || self.tick % 6 == 0) {
            self.hover = self.pick(self.px, self.py);
            self.pmoved = false;
        }

        self.labels.clear();
        let put = |s: &State, out: &mut Vec<f32>, i: u32, kind: f32| {
            if let Some((x, y, w)) = s.project(s.node_pos(i as usize)) {
                if x > -40.0 && y > -20.0 && x < s.w + 40.0 && y < s.h + 20.0 {
                    let a = (1.0 - (w - dist + 0.15) * 1.6).clamp(0.12, 1.0);
                    out.extend_from_slice(&[i as f32, x, y, a, kind]);
                }
            }
        };
        let mut out = core::mem::take(&mut self.labels);
        if self.hover >= 0 && self.hover != self.sel {
            put(self, &mut out, self.hover as u32, 3.0);
        }
        if self.sel >= 0 {
            put(self, &mut out, self.sel as u32, 2.0);
        }
        for idx in 0..self.near.len() {
            let i = self.near[idx];
            if i as i32 != self.hover {
                put(self, &mut out, i, 1.0);
            }
        }
        for idx in 0..self.top.len() {
            let i = self.top[idx];
            if i as i32 != self.sel && i as i32 != self.hover && !self.near.contains(&i) {
                put(self, &mut out, i, 0.0);
            }
        }
        let mut kept = 0usize;
        let mut k = 0usize;
        while k < out.len() {
            let (x, y) = (out[k + 1], out[k + 2]);
            let mut clash = false;
            let mut j = 0usize;
            while j < kept * 5 {
                if (out[j + 1] - x).abs() < 130.0 && (out[j + 2] - y).abs() < 24.0 {
                    clash = true;
                    break;
                }
                j += 5;
            }
            if !clash {
                if kept * 5 != k {
                    out.copy_within(k..k + 5, kept * 5);
                }
                kept += 1;
            }
            k += 5;
        }
        out.truncate(kept * 5);
        self.labels = out;

        self.pulse_line_verts.clear();
        self.pulse_pt_verts.clear();
        let now = self.last_t;
        let has_heat = now < self.heat_until;
        if !self.edge_pulses.is_empty()
            || !self.node_flashes.is_empty()
            || !self.path_anims.is_empty()
            || has_heat
        {
            let n = self.n;
            self.edge_pulses.retain(|p| (p.u as usize) < n && (p.v as usize) < n && now - p.born < p.dur);
            self.node_flashes.retain(|f| (f.i as usize) < n && now - f.born < f.dur);

            let mut pl = core::mem::take(&mut self.pulse_line_verts);
            let mut pp = core::mem::take(&mut self.pulse_pt_verts);
            for idx in 0..self.edge_pulses.len() {
                let p = self.edge_pulses[idx];
                let prog = ((now - p.born) / p.dur).clamp(0.0, 1.0) as f32;
                let fade = (1.0 - prog).powf(1.35);
                let col = pulse_rgb(p.hue);
                let a = self.node_pos(p.u as usize);
                let b = self.node_pos(p.v as usize);
                let la = fade * 0.95;
                pl.extend_from_slice(&[a[0], a[1], a[2], col[0], col[1], col[2], la]);
                pl.extend_from_slice(&[b[0], b[1], b[2], col[0], col[1], col[2], la]);
                // Traveling comet head along a -> b
                let sx = a[0] + (b[0] - a[0]) * prog;
                let sy = a[1] + (b[1] - a[1]) * prog;
                let sz = a[2] + (b[2] - a[2]) * prog;
                let cr = col[0] + (1.0 - col[0]) * 0.55;
                let cg = col[1] + (1.0 - col[1]) * 0.55;
                let cb = col[2] + (1.0 - col[2]) * 0.55;
                let sz_pt = 0.06 + 0.045 * (1.0 - prog * 0.5);
                pp.extend_from_slice(&[sx, sy, sz, cr, cg, cb, fade, sz_pt]);
            }
            for idx in 0..self.node_flashes.len() {
                let f = self.node_flashes[idx];
                let prog = ((now - f.born) / f.dur).clamp(0.0, 1.0) as f32;
                let fade = (1.0 - prog).powf(1.25);
                let col = pulse_rgb(f.hue);
                let pos = self.node_pos(f.i as usize);
                let sz_pt = 0.075 + 0.11 * prog;
                pp.extend_from_slice(&[pos[0], pos[1], pos[2], col[0], col[1], col[2], fade, sz_pt]);
            }
            // Parallel path animations: one independent wave per agent event.
            let mut anims = core::mem::take(&mut self.path_anims);
            anims.retain(|a| {
                now - a.born < a.travel_ms + a.hold_ms + ANIM_FADE_MS
                    && a.nodes.iter().all(|&i| (i as usize) < n)
                    && a
                        .edges
                        .iter()
                        .all(|&(u, v)| (u as usize) < n && (v as usize) < n)
            });
            for a in &anims {
                let elapsed = (now - a.born).max(0.0);
                let end = a.travel_ms + a.hold_ms;
                let fade = ((end + ANIM_FADE_MS - elapsed) / ANIM_FADE_MS).clamp(0.0, 1.0) as f32;
                let in_hold = elapsed >= a.travel_ms;
                let wave = 0.72 + 0.28 * (elapsed / 520.0 * TAU as f64).sin() as f32;
                let col = pulse_rgb(a.hue);
                let sequential = a.hop_ms > 0.0;
                // Before the first pass finishes, the wave runs once; during
                // the hold it loops so the finished path keeps pulsing.
                let loop_t = if in_hold && a.travel_ms > 0.0 {
                    elapsed % a.travel_ms
                } else {
                    elapsed.min(a.travel_ms)
                };
                for (k, &(u, v)) in a.edges.iter().enumerate() {
                    let (p, head) = if sequential {
                        let start = k as f64 * a.hop_ms;
                        let p = ((loop_t - start) / a.hop_ms).clamp(0.0, 1.0);
                        (p, loop_t >= start && loop_t < start + a.hop_ms)
                    } else {
                        let p = if a.travel_ms > 0.0 {
                            (loop_t / a.travel_ms).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        (p, a.travel_ms > 0.0)
                    };
                    let a_pos = self.node_pos(u as usize);
                    let b_pos = self.node_pos(v as usize);
                    let la = if in_hold {
                        0.40 + 0.42 * wave
                    } else if sequential {
                        if loop_t >= (k as f64 + 1.0) * a.hop_ms {
                            0.82
                        } else if loop_t >= k as f64 * a.hop_ms {
                            0.40 + 0.25 * wave
                        } else {
                            0.0
                        }
                    } else {
                        0.40 + 0.42 * wave
                    } * fade;
                    if la > 0.01 {
                        pl.extend_from_slice(&[
                            a_pos[0], a_pos[1], a_pos[2], col[0], col[1], col[2], la,
                        ]);
                        pl.extend_from_slice(&[
                            b_pos[0], b_pos[1], b_pos[2], col[0], col[1], col[2], la,
                        ]);
                    }
                    if head {
                        let cp = p as f32;
                        let sx = a_pos[0] + (b_pos[0] - a_pos[0]) * cp;
                        let sy = a_pos[1] + (b_pos[1] - a_pos[1]) * cp;
                        let sz = a_pos[2] + (b_pos[2] - a_pos[2]) * cp;
                        let cr = col[0] + (1.0 - col[0]) * 0.55;
                        let cg = col[1] + (1.0 - col[1]) * 0.55;
                        let cb = col[2] + (1.0 - col[2]) * 0.55;
                        let sz_pt = 0.06 + 0.045 * (1.0 - cp * 0.5);
                        pp.extend_from_slice(&[sx, sy, sz, cr, cg, cb, fade, sz_pt]);
                    }
                }
                for (i, &ni) in a.nodes.iter().enumerate() {
                    let lit = in_hold || !sequential || loop_t + 1e-6 >= i as f64 * a.hop_ms;
                    if !lit {
                        continue;
                    }
                    let na = if in_hold {
                        0.45 + 0.40 * wave
                    } else if sequential {
                        0.70 + 0.25 * wave
                    } else {
                        0.50 + 0.38 * wave
                    } * fade;
                    if na <= 0.02 {
                        continue;
                    }
                    let pos = self.node_pos(ni as usize);
                    let sz = 0.065 + 0.085 * na;
                    pp.extend_from_slice(&[pos[0], pos[1], pos[2], col[0], col[1], col[2], na, sz]);
                }
            }
            self.path_anims = anims;

            // Long-lived trail: faint glow on nodes touched in the last minutes.
            let heat_n = self.heat.len().min(n);
            for i in 0..heat_n {
                if self.heat[i] <= 0.0 {
                    continue;
                }
                let age = (now - self.heat_born[i]).max(0.0);
                let life = (1.0 - age / TRAIL_MAX_AGE_MS).clamp(0.0, 1.0) as f32;
                let a = self.heat[i] * life * 0.5f32.powf(age as f32 / TRAIL_HALFLIFE_MS);
                if a < TRAIL_MIN {
                    self.heat[i] = 0.0;
                    continue;
                }
                let col = pulse_rgb(self.heat_hue[i]);
                let pos = self.node_pos(i);
                let sz = 0.04 + 0.05 * a;
                pp.extend_from_slice(&[pos[0], pos[1], pos[2], col[0], col[1], col[2], a * 0.5, sz]);
            }
            self.pulse_line_verts = pl;
            self.pulse_pt_verts = pp;
        }

        let d = self.dirty;
        self.dirty = 0;
        d
    }

    pub fn pulse_edge(&mut self, u: usize, v: usize, hue: u32, dur_ms: f32) {
        if u >= self.n || v >= self.n || u == v {
            return;
        }
        if self.edge_pulses.len() >= MAX_PULSES {
            self.edge_pulses.remove(0);
        }
        self.edge_pulses.push(EdgePulse {
            u: u as u32,
            v: v as u32,
            born: self.last_t,
            dur: (dur_ms.max(200.0)) as f64,
            hue: (hue as usize % PULSE_PAL.len()) as u8,
        });
    }

    pub fn pulse_node(&mut self, i: usize, hue: u32, dur_ms: f32) {
        if i >= self.n {
            return;
        }
        if self.node_flashes.len() >= MAX_FLASHES {
            self.node_flashes.remove(0);
        }
        self.node_flashes.push(NodeFlash {
            i: i as u32,
            born: self.last_t,
            dur: (dur_ms.max(200.0)) as f64,
            hue: (hue as usize % PULSE_PAL.len()) as u8,
        });
    }

    fn lookup(&self, id: &str) -> Option<usize> {
        self.id_map.get(id).map(|&i| i as usize).filter(|&i| i < self.n)
    }

    fn mark_heat(&mut self, i: usize, hue: u32) {
        if i >= self.n || i >= self.heat.len() {
            return;
        }
        self.heat[i] = (self.heat[i] + 0.7).min(1.0);
        self.heat_hue[i] = (hue as usize % PULSE_PAL.len()) as u8;
        self.heat_born[i] = self.last_t;
        self.heat_until = self.heat_until.max(self.last_t + TRAIL_MAX_AGE_MS);
    }

    /// Fly the camera to the centroid of the given node ids and frame them.
    /// Returns the number of matched nodes (0 = nothing moved).
    pub fn focus_nodes(&mut self, nodes: &str) -> usize {
        let mut c = [0.0f32; 3];
        let mut count = 0usize;
        for id in nodes.split('\n').map(str::trim).filter(|s| !s.is_empty()).take(48) {
            if let Some(i) = self.lookup(id) {
                let p = self.node_pos(i);
                for a in 0..3 {
                    c[a] += p[a];
                }
                count += 1;
            }
        }
        if count == 0 {
            return 0;
        }
        let inv = 1.0 / count as f32;
        let center = [c[0] * inv, c[1] * inv, c[2] * inv];
        let mut radius = 0.2f32;
        for id in nodes.split('\n').map(str::trim).filter(|s| !s.is_empty()).take(48) {
            if let Some(i) = self.lookup(id) {
                let p = self.node_pos(i);
                let d = ((p[0] - center[0]).powi(2)
                    + (p[1] - center[1]).powi(2)
                    + (p[2] - center[2]).powi(2))
                    .sqrt();
                if d > radius {
                    radius = d;
                }
            }
        }
        self.cam.goal_target = center;
        self.cam.goal_dist = (radius * 3.0 + 0.6).clamp(0.9, 3.4);
        self.cam.idle = 0.0;
        count
    }

    fn push_anim(&mut self, anim: PathAnim) {
        if self.path_anims.len() >= MAX_ANIMS {
            self.path_anims.remove(0);
        }
        self.path_anims.push(anim);
    }

    /// Start a path animation for one agent activity event. Ids are resolved
    /// against the loaded graph; the animation runs next to all other active
    /// paths. Falls back to a neighbor burst, a chain of the listed nodes, or
    /// the hub node when there are no explicit edges. Returns the number of
    /// lit nodes and edges.
    pub fn pulse_event(&mut self, nodes: &str, edges: &str, hue: u32) -> usize {
        if self.n == 0 {
            return 0;
        }
        let hue = (hue as usize % PULSE_PAL.len()) as u8;
        let mut idxs: Vec<u32> = Vec::new();
        for id in nodes.split('\n').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(i) = self.lookup(id) {
                self.mark_heat(i, hue as u32);
                if !idxs.contains(&(i as u32)) {
                    idxs.push(i as u32);
                }
            }
        }
        let mut ev_edges: Vec<(u32, u32)> = Vec::new();
        let mut it = edges.split('\n').map(str::trim).filter(|s| !s.is_empty());
        while let (Some(a), Some(b)) = (it.next(), it.next()) {
            if let (Some(u), Some(v)) = (self.lookup(a), self.lookup(b)) {
                if u != v && !ev_edges.contains(&(u as u32, v as u32)) {
                    ev_edges.push((u as u32, v as u32));
                }
            }
        }
        let born = self.last_t;
        if !ev_edges.is_empty() {
            // Sequential path: the wave reaches node i at i * hop, edge k at
            // (k + 1) * hop; travel = hops * hop, then hold + fade.
            let hops = ev_edges.len() as f64;
            let lit = idxs.len() + ev_edges.len();
            self.push_anim(PathAnim {
                nodes: idxs,
                edges: ev_edges,
                hue,
                born,
                hop_ms: ANIM_HOP_MS,
                travel_ms: hops * ANIM_HOP_MS,
                hold_ms: ANIM_HOLD_MS,
            });
            lit
        } else if idxs.len() >= 1 {
            let mut lit = idxs.len();
            let mut anim = PathAnim {
                nodes: idxs.clone(),
                edges: Vec::new(),
                hue,
                born,
                hop_ms: 0.0,
                travel_ms: ANIM_BURST_MS,
                hold_ms: ANIM_HOLD_MS,
            };
            if idxs.len() == 1 {
                // Single node: burst to its neighbors, all edges in parallel.
                let center = idxs[0] as usize;
                let (a, b) = (self.off[center] as usize, self.off[center + 1] as usize);
                let mut seen: Vec<u32> = Vec::new();
                for k in a..b {
                    let nb = self.adj[k];
                    if nb == idxs[0] || seen.contains(&nb) {
                        continue;
                    }
                    seen.push(nb);
                    anim.edges.push((idxs[0], nb));
                    anim.nodes.push(nb);
                    self.mark_heat(nb as usize, hue as u32);
                    if anim.edges.len() >= 8 {
                        break;
                    }
                }
            } else {
                // Several nodes without explicit edges: chain them in order.
                for w in idxs.windows(2) {
                    anim.edges.push((w[0], w[1]));
                }
                anim.hop_ms = ANIM_HOP_MS;
                anim.travel_ms = anim.edges.len() as f64 * ANIM_HOP_MS;
            }
            if anim.edges.is_empty() {
                anim.travel_ms = 500.0;
                anim.hold_ms = 1800.0;
            }
            lit += anim.edges.len();
            self.push_anim(anim);
            lit
        } else {
            // No known nodes: flash the hub node so the event still shows.
            self.mark_heat(0, hue as u32);
            self.push_anim(PathAnim {
                nodes: vec![0],
                edges: Vec::new(),
                hue,
                born,
                hop_ms: 0.0,
                travel_ms: 500.0,
                hold_ms: 1800.0,
            });
            1
        }
    }

    pub fn active_pulses(&self) -> usize {
        self.path_anims.len()
    }

    pub fn pointer_down(&mut self, x: f32, y: f32, button: u32) {
        self.px = x;
        self.py = y;
        self.inside = true;
        self.pmoved = true;
        self.drag = if button == 0 { 1 } else { 2 };
        self.lastx = x;
        self.lasty = y;
        self.travel = 0.0;
        self.cam.vyaw = 0.0;
        self.cam.vpitch = 0.0;
        self.cam.idle = 0.0;
    }

    pub fn pointer_move(&mut self, x: f32, y: f32) {
        self.px = x;
        self.py = y;
        self.inside = true;
        self.pmoved = true;
        if self.drag == 0 {
            return;
        }
        let (dx, dy) = (x - self.lastx, y - self.lasty);
        self.lastx = x;
        self.lasty = y;
        self.travel += dx.abs() + dy.abs();
        self.cam.idle = 0.0;
        if self.drag == 1 {
            self.cam.yaw -= dx * 0.0055;
            self.cam.pitch += dy * 0.0055;
            self.cam.vyaw = -dx * 0.33;
            self.cam.vpitch = dy * 0.33;
            self.cam.pitch_lock = false;
        } else {
            let c = &mut self.cam;
            let s = c.dist * 0.0014;
            let right = [c.yaw.cos(), 0.0, -c.yaw.sin()];
            for a in 0..3 {
                c.goal_target[a] -= right[a] * dx * s;
            }
            c.goal_target[1] += dy * s;
            c.target = c.goal_target;
        }
    }

    pub fn pointer_up(&mut self) -> i32 {
        let click = self.drag == 1 && self.travel < 8.0;
        self.drag = 0;
        if click {
            let h = self.pick(self.px, self.py);
            self.select(h);
            if h >= 0 {
                self.focus(h);
            }
            return h;
        }
        -2
    }

    pub fn pointer_leave(&mut self) {
        self.inside = false;
        self.hover = -1;
    }

    pub fn wheel(&mut self, dy: f32) {
        let c = &mut self.cam;
        c.goal_dist = (c.goal_dist * (dy.clamp(-300.0, 300.0) * 0.0012).exp()).clamp(0.35, 12.0);
        c.idle = 0.0;
    }

    pub fn toggle_spin(&mut self) -> u32 {
        self.cam.spin = !self.cam.spin;
        self.cam.spin as u32
    }
}

fn galaxy_dust(s: u32) -> [f32; 3] {
    let u = rf(s, 30);
    if u < 0.68 {
        let arm = (mix(s) % ARMS as u32) as f32;
        let r = 0.1 + 1.85 * rf(s, 31).powf(0.85);
        let th = arm * TAU / ARMS as f32 + r * 1.9 + gauss(s, 32) * 0.2 * (0.35 + r * 0.3);
        [r * th.cos(), gauss(s, 36) * 0.02, r * th.sin()]
    } else if u < 0.9 {
        let r = 1.0 + gauss(s, 40) * 0.13;
        let th = rf(s, 44) * TAU;
        [r * th.cos(), gauss(s, 45) * 0.012, r * th.sin()]
    } else {
        let r = rf(s, 50).powi(2) * 0.38;
        let th = rf(s, 51) * TAU;
        [r * th.cos(), gauss(s, 52) * 0.06 * (1.0 - r), r * th.sin()]
    }
}

#[no_mangle]
pub extern "C" fn mh_alloc(bytes: usize) -> *mut u8 {
    let mut v = Vec::<u64>::with_capacity(bytes.div_ceil(8).max(1));
    let p = v.as_mut_ptr();
    core::mem::forget(v);
    p as *mut u8
}

#[no_mangle]
pub unsafe extern "C" fn mh_free(p: *mut u8, bytes: usize) {
    drop(Vec::from_raw_parts(p as *mut u64, 0, bytes.div_ceil(8).max(1)));
}

#[no_mangle]
pub unsafe extern "C" fn mh_load(n: usize, types: *const u8, m: usize, edges: *const u32, ids: *const u8, ids_len: usize) -> usize {
    let t = core::slice::from_raw_parts(types, n);
    let e = core::slice::from_raw_parts(edges, m * 2);
    let i = core::slice::from_raw_parts(ids, ids_len);
    st().build(t, e, i)
}

#[no_mangle]
pub extern "C" fn mh_frame(t: f64, w: f32, h: f32, dpr: f32) -> u32 {
    st().frame(t, w, h, dpr)
}

#[no_mangle]
pub extern "C" fn mh_verts() -> *const f32 {
    st().verts.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_points() -> usize {
    st().points
}

#[no_mangle]
pub extern "C" fn mh_lines() -> *const u32 {
    st().lines.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_node_lines() -> usize {
    st().node_lines
}

#[no_mangle]
pub extern "C" fn mh_mesh_lines() -> usize {
    st().mesh_lines
}

#[no_mangle]
pub extern "C" fn mh_sel_lines() -> *const u32 {
    st().sel_lines.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_sel_len() -> usize {
    st().sel_lines.len()
}

#[no_mangle]
pub extern "C" fn mh_uniforms() -> *const f32 {
    st().uni.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_labels() -> *const f32 {
    st().labels.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_labels_len() -> usize {
    st().labels.len()
}

#[no_mangle]
pub extern "C" fn mh_hover() -> i32 {
    st().hover
}

#[no_mangle]
pub extern "C" fn mh_selected() -> i32 {
    st().sel
}

#[no_mangle]
pub extern "C" fn mh_degree(i: usize) -> u32 {
    st().deg.get(i).copied().unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn mh_orphans() -> u32 {
    st().orphans
}

#[no_mangle]
pub extern "C" fn mh_communities() -> usize {
    st().ncomm
}

#[no_mangle]
pub extern "C" fn mh_select(i: i32) {
    st().select(i)
}

#[no_mangle]
pub extern "C" fn mh_focus(i: i32) {
    st().focus(i)
}

#[no_mangle]
pub extern "C" fn mh_mode(m: f32) {
    st().set_mode(m)
}

#[no_mangle]
pub extern "C" fn mh_reset() {
    st().reset()
}

#[no_mangle]
pub extern "C" fn mh_spin() -> u32 {
    st().toggle_spin()
}

#[no_mangle]
pub extern "C" fn mh_down(x: f32, y: f32, b: u32) {
    st().pointer_down(x, y, b)
}

#[no_mangle]
pub extern "C" fn mh_move(x: f32, y: f32) {
    st().pointer_move(x, y)
}

#[no_mangle]
pub extern "C" fn mh_up() -> i32 {
    st().pointer_up()
}

#[no_mangle]
pub extern "C" fn mh_leave() {
    st().pointer_leave()
}

#[no_mangle]
pub extern "C" fn mh_wheel(dy: f32) {
    st().wheel(dy)
}

#[no_mangle]
pub extern "C" fn mh_pulse_edge(u: usize, v: usize, hue: u32, dur_ms: f32) {
    st().pulse_edge(u, v, hue, dur_ms)
}

#[no_mangle]
pub extern "C" fn mh_pulse_node(i: usize, hue: u32, dur_ms: f32) {
    st().pulse_node(i, hue, dur_ms)
}

#[no_mangle]
pub extern "C" fn mh_pulse_event(
    nodes: *const u8,
    nodes_len: usize,
    edges: *const u8,
    edges_len: usize,
    hue: u32,
) -> usize {
    let n = if nodes.is_null() || nodes_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(nodes, nodes_len) }
    };
    let e = if edges.is_null() || edges_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(edges, edges_len) }
    };
    st().pulse_event(
        core::str::from_utf8(n).unwrap_or(""),
        core::str::from_utf8(e).unwrap_or(""),
        hue,
    )
}

#[no_mangle]
pub extern "C" fn mh_active_pulses() -> usize {
    st().active_pulses()
}

#[no_mangle]
pub extern "C" fn mh_focus_nodes(nodes: *const u8, nodes_len: usize) -> usize {
    let bytes = if nodes.is_null() || nodes_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(nodes, nodes_len) }
    };
    st().focus_nodes(core::str::from_utf8(bytes).unwrap_or(""))
}

#[no_mangle]
pub extern "C" fn mh_pulse_line_verts() -> *const f32 {
    st().pulse_line_verts.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_pulse_line_count() -> usize {
    st().pulse_line_verts.len() / 7
}

#[no_mangle]
pub extern "C" fn mh_pulse_pt_verts() -> *const f32 {
    st().pulse_pt_verts.as_ptr()
}

#[no_mangle]
pub extern "C" fn mh_pulse_pt_count() -> usize {
    st().pulse_pt_verts.len() / 8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize) -> (Vec<u8>, Vec<u32>, Vec<u8>) {
        let types: Vec<u8> = (0..n).map(|i| (i % 5) as u8).collect();
        let mut edges = Vec::new();
        for i in 1..n {
            edges.push(0);
            edges.push(i as u32);
            edges.push(i as u32);
            edges.push(((i * 7 + 3) % n) as u32);
        }
        let ids: Vec<u8> = (0..n).map(|i| format!("node:{}", i)).collect::<Vec<_>>().join("\n").into_bytes();
        (types, edges, ids)
    }

    #[test]
    fn builds_finite_buffers() {
        let (t, e, i) = sample(500);
        let mut s = State::new();
        let p = s.build(&t, &e, &i);
        assert!(p > 500);
        assert_eq!(s.verts.len(), p * STRIDE);
        assert!(s.verts.iter().all(|v| v.is_finite()));
        assert!(s.lines.iter().all(|&l| (l as usize) < p));
        assert_eq!(s.node_lines + s.mesh_lines, s.lines.len());
        assert_eq!(s.orphans, 0);
    }

    #[test]
    fn caps_drawn_edges_on_huge_graphs() {
        let (t, e, i) = sample(EDGE_DRAW_CAP);
        let mut s = State::new();
        s.build(&t, &e, &i);
        assert!(s.m > EDGE_DRAW_CAP);
        assert_eq!(s.node_lines, EDGE_DRAW_CAP * 2);
        s.select(0);
        assert_eq!(s.sel_lines.len(), s.deg[0] as usize * 2);
    }

    #[test]
    fn deterministic_layout() {
        let (t, e, i) = sample(300);
        let mut a = State::new();
        let mut b = State::new();
        a.build(&t, &e, &i);
        b.build(&t, &e, &i);
        assert_eq!(a.verts, b.verts);
    }

    #[test]
    fn picks_projected_node() {
        let (t, e, i) = sample(200);
        let mut s = State::new();
        s.build(&t, &e, &i);
        s.frame(16.0, 800.0, 600.0, 1.0);
        let target = s.top[0] as usize;
        let (x, y, _) = s.project(s.node_pos(target)).unwrap();
        assert!(s.pick(x, y) >= 0);
    }

    #[test]
    fn select_builds_red_edges() {
        let (t, e, i) = sample(50);
        let mut s = State::new();
        s.build(&t, &e, &i);
        s.select(0);
        assert_eq!(s.sel_lines.len(), s.deg[0] as usize * 2);
        s.select(-1);
        assert!(s.sel_lines.is_empty());
    }

    #[test]
    fn ignores_bad_edges() {
        let types = vec![0u8; 3];
        let edges = vec![0, 1, 1, 1, 2, 99];
        let mut s = State::new();
        s.build(&types, &edges, b"a\nb\nc");
        assert_eq!(s.m, 1);
        assert_eq!(s.orphans, 1);
    }

    #[test]
    fn empty_graph() {
        let mut s = State::new();
        let p = s.build(&[], &[], b"");
        assert!(p > 0);
        assert_eq!(s.n, 0);
        s.frame(1.0, 100.0, 100.0, 1.0);
        assert_eq!(s.pick(50.0, 50.0), -1);
    }

    #[test]
    fn pulses_emit_and_expire_cleanly() {
        let (t, e, i) = sample(20);
        let mut s = State::new();
        s.build(&t, &e, &i);
        s.frame(1000.0, 800.0, 600.0, 1.0);
        s.pulse_edge(0, 1, 0, 1500.0);
        s.pulse_node(0, 1, 1500.0);
        s.frame(1500.0, 800.0, 600.0, 1.0);
        assert_eq!(s.pulse_line_verts.len(), 2 * 7);
        assert_eq!(s.pulse_pt_verts.len(), 2 * 8);
        assert!(s.pulse_line_verts.iter().all(|v| v.is_finite()));
        assert!(s.pulse_pt_verts.iter().all(|v| v.is_finite()));
        s.frame(3000.0, 800.0, 600.0, 1.0);
        assert!(s.pulse_line_verts.is_empty());
        assert!(s.pulse_pt_verts.is_empty());
    }

    #[test]
    fn pulse_event_animates_paths_in_parallel() {
        let (t, e, i) = sample(6);
        let mut s = State::new();
        s.build(&t, &e, &i);
        s.frame(1000.0, 800.0, 600.0, 1.0);
        // Two agents start paths at the same time: both animate together.
        let n1 = s.pulse_event("node:0\nnode:1\nnode:2", "node:0\nnode:1\nnode:1\nnode:2", 3);
        let n2 = s.pulse_event("node:3\nnode:4", "node:3\nnode:4", 5);
        assert_eq!(n1, 5);
        assert_eq!(n2, 3);
        assert_eq!(s.active_pulses(), 2);
        s.frame(1500.0, 800.0, 600.0, 1.0);
        assert!(s.pulse_line_verts.len() >= 2 * 7);
        assert!(!s.pulse_pt_verts.is_empty());
        assert!(s.pulse_line_verts.iter().all(|v| v.is_finite()));
        // After the waves complete (path 1: 2 hops = 840 ms) both paths are
        // still pulsing during the hold, then fade and drop.
        s.frame(2600.0, 800.0, 600.0, 1.0);
        assert_eq!(s.active_pulses(), 2);
        assert_eq!(s.pulse_line_verts.len(), 3 * 2 * 7);
        // single node without edges: parallel neighbor burst
        let n = s.pulse_event("node:0", "", 1);
        assert!(n >= 2);
        // unknown ids: hub fallback flash
        assert_eq!(s.pulse_event("missing", "", 2), 1);
        assert_eq!(s.active_pulses(), 4);
        // Everything ends; the long trail stays.
        s.frame(7000.0, 800.0, 600.0, 1.0);
        assert!(s.active_pulses() == 0);
        assert!(s.pulse_line_verts.is_empty());
        assert!(!s.pulse_pt_verts.is_empty());
    }

    #[test]
    fn focus_nodes_frames_centroid() {
        let (t, e, i) = sample(6);
        let mut s = State::new();
        s.build(&t, &e, &i);
        s.frame(1000.0, 800.0, 600.0, 1.0);
        assert_eq!(s.focus_nodes("node:0\nnode:1"), 2);
        assert!(s.cam.goal_target != [0.0; 3]);
        assert!(s.cam.goal_dist >= 0.9 && s.cam.goal_dist <= 3.4);
        assert_eq!(s.focus_nodes("missing"), 0);
    }
}
