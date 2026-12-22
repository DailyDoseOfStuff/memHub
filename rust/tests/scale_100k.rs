//! Scale and invariant tests for `layout_bh`, `analyze`, and `export` up to
//! 100,000 nodes.

use memhub::analyze;
use memhub::export;
use memhub::layout::{Link, KNN_K, MIN_COS};
use memhub::layout_bh;
use memhub::model::{Edge, Node, Note, StoreData};
use memhub::store::GraphStore;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Instant;

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> f64 {
        let a = self.0.wrapping_add(0x6D2B79F5);
        let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
        t = (t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61))) ^ t;
        self.0 = a;
        ((t ^ (t >> 14)) as f64) / 4294967296.0
    }
}

fn build_synthetic_galaxy(
    n: usize,
    num_galaxies: usize,
) -> (Vec<String>, Vec<Link>, BTreeMap<String, String>) {
    let mut ids = Vec::with_capacity(n);
    let mut types = BTreeMap::new();
    let mut links = Vec::with_capacity(n * 2);

    for g in 0..num_galaxies {
        let pid = format!("project:g{:03}", g);
        types.insert(pid.clone(), "project".to_string());
        ids.push(pid);
    }

    for i in num_galaxies..n {
        let g = i % num_galaxies;
        let nid = format!("concept:n{:06}", i);
        types.insert(nid.clone(), "concept".to_string());
        ids.push(nid.clone());

        let core = format!("project:g{:03}", g);
        let (source, target) = if core < nid {
            (core, nid.clone())
        } else {
            (nid.clone(), core)
        };
        links.push(Link {
            source,
            target,
            w: 1.0,
            real: true,
            sim: None,
        });

        // Intra-galaxy ring edge to create rich local structure.
        if i >= num_galaxies * 2 {
            let prev = format!("concept:n{:06}", i - num_galaxies);
            let (s, t) = if prev < nid {
                (prev, nid)
            } else {
                (nid, prev)
            };
            links.push(Link {
                source: s,
                target: t,
                w: 0.8,
                real: true,
                sim: None,
            });
        }
    }

    ids.sort();
    links.sort_by(|a, b| a.source.cmp(&b.source).then_with(|| a.target.cmp(&b.target)));
    (ids, links, types)
}

#[inline]
fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn verify_galaxy_invariants(
    ids: &[String],
    coords: &[[f64; 3]],
    num_galaxies: usize,
) {
    assert_eq!(coords.len(), ids.len());

    let mut min_c = [f64::INFINITY; 3];
    let mut max_c = [f64::NEG_INFINITY; 3];
    let mut by_id = HashMap::with_capacity(ids.len());
    for (i, id) in ids.iter().enumerate() {
        let p = coords[i];
        assert!(p.iter().all(|v| v.is_finite()), "non-finite coord at {}", id);
        for d in 0..3 {
            if p[d] < min_c[d] {
                min_c[d] = p[d];
            }
            if p[d] > max_c[d] {
                max_c[d] = p[d];
            }
        }
        by_id.insert(id.as_str(), p);
    }

    // Bounding radius must be non-collapsed.
    let diag = dist(min_c, max_c);
    assert!(diag > 50.0, "layout collapsed: bounding diagonal {}", diag);

    // Members attached to a project core must be closer on average to their own
    // core than to a random non-member core.
    let cores: Vec<[f64; 3]> = (0..num_galaxies)
        .map(|g| by_id[format!("project:g{:03}", g).as_str()])
        .collect();

    let mut sum_own = 0.0f64;
    let mut sum_other = 0.0f64;
    let mut sampled = 0usize;
    let stride = (ids.len() / 2000).max(1);

    for (i, id) in ids.iter().enumerate().step_by(stride) {
        if !id.starts_with("concept:n") {
            continue;
        }
        let num: usize = id["concept:n".len()..].parse().unwrap();
        let own_g = num % num_galaxies;
        let other_g = (own_g + 1) % num_galaxies;
        sum_own += dist(coords[i], cores[own_g]);
        sum_other += dist(coords[i], cores[other_g]);
        sampled += 1;
    }
    assert!(sampled > 100);
    let mean_own = sum_own / sampled as f64;
    let mean_other = sum_other / sampled as f64;
    assert!(
        mean_own < mean_other,
        "galaxy clustering violated: mean_own={:.2} >= mean_other={:.2}",
        mean_own,
        mean_other
    );
}

#[test]
fn layout_bh_10k_nodes_deterministic_and_clustered() {
    let n = 10_000usize;
    let num_galaxies = 8usize;
    let (ids, links, types) = build_synthetic_galaxy(n, num_galaxies);
    let hashes = BTreeMap::new();

    let t0 = Instant::now();
    let (h1, c1) = layout_bh::compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), None);
    let dt = t0.elapsed();
    eprintln!("layout_bh 10k nodes took {:?}", dt);

    let (h2, c2) = layout_bh::compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), None);
    assert_eq!(h1, h2);
    assert_eq!(c1, c2);

    verify_galaxy_invariants(&ids, &c1, num_galaxies);

    // Also verify BTreeMap wrapper matches flat coordinates.
    let (_hm, map) = layout_bh::compute_layout_bh(&ids, &links, &BTreeMap::new(), &hashes, Some(&types));
    assert_eq!(map.len(), n);
    assert_eq!(map[&ids[0]], c1[0]);
    assert_eq!(map[&ids[n - 1]], c1[n - 1]);
}

#[test]
fn layout_bh_100k_nodes_scales_and_clusters() {
    let n = 100_000usize;
    let num_galaxies = 10usize;
    let (ids, links, types) = build_synthetic_galaxy(n, num_galaxies);
    let hashes = BTreeMap::new();

    let t0 = Instant::now();
    let (h1, c1) = layout_bh::compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), None);
    let dt = t0.elapsed();
    eprintln!("layout_bh 100k nodes (120 iters) took {:?}", dt);

    assert_eq!(h1.len(), 16);
    verify_galaxy_invariants(&ids, &c1, num_galaxies);

    // Repeatability check at 100k with a quick iteration check so debug runs stay snappy.
    let (ha, ca) = layout_bh::compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), Some(10));
    let (hb, cb) = layout_bh::compute_layout_bh_flat(&ids, &links, &hashes, Some(&types), Some(10));
    assert_eq!(ha, hb);
    assert_eq!(ca, cb);
}

#[test]
fn lsh_mutual_knn_10k_vectors_fast_and_pure() {
    let n = 10_000usize;
    let dim = 64usize;
    let clusters = 10usize;
    let mut rng = Rng(42);
    let mut centers = Vec::with_capacity(clusters);
    for _ in 0..clusters {
        centers.push((0..dim).map(|_| (rng.next() * 2.0 - 1.0) as f32).collect::<Vec<_>>());
    }

    let mut entries = Vec::with_capacity(n);
    for i in 0..n {
        let c = i % clusters;
        let vec: Vec<f32> = centers[c]
            .iter()
            .map(|&v| v + (rng.next() as f32 * 2.0 - 1.0) * 0.12)
            .collect();
        entries.push((format!("v:{:06}", i), vec));
    }

    let t0 = Instant::now();
    let links_a = layout_bh::mutual_knn_fast_f32(&entries, KNN_K, MIN_COS);
    let dt = t0.elapsed();
    let links_b = layout_bh::mutual_knn_fast_f32(&entries, KNN_K, MIN_COS);
    eprintln!("lsh mutual_knn_fast 10k x {}d took {:?} -> {} links", dim, dt, links_a.len());

    assert_eq!(links_a, links_b, "LSH must be deterministic");
    assert!(links_a.len() > n / 2, "too few links found: {}", links_a.len());
    for l in &links_a {
        assert!(!l.real);
        assert!(l.w >= MIN_COS);
        assert!(l.source < l.target);
        let a: usize = l.source[2..].parse().unwrap();
        let b: usize = l.target[2..].parse().unwrap();
        assert_eq!(a % clusters, b % clusters, "cross-cluster false link: {:?}", l);
    }
}

#[test]
fn analyze_and_export_invariants_at_scale() {
    // 10,000-node clustered store with known communities, bridge, and cycle.
    let mut data = StoreData::default();
    let clusters = 20usize;
    let per_cluster = 500usize;
    let n = clusters * per_cluster;

    for c in 0..clusters {
        for j in 0..per_cluster {
            let idx = c * per_cluster + j;
            let id = format!("node:{:05}", idx);
            data.nodes.insert(
                id.clone(),
                Node {
                    id,
                    kind: if j == 0 { "project" } else { "file" }.to_string(),
                    label: format!("N-{:05}", idx),
                    meta: json!({ "cluster": c }),
                    ..Default::default()
                },
            );
        }
        // Dense star + ring inside each cluster.
        let hub = format!("node:{:05}", c * per_cluster);
        for j in 1..per_cluster {
            let cur = format!("node:{:05}", c * per_cluster + j);
            data.edges.push(Edge {
                id: format!("e:hub:{}:{}", c, j),
                source: hub.clone(),
                target: cur.clone(),
                kind: "contains".into(),
                weight: 2.0,
                ..Default::default()
            });
            let next_j = if j + 1 < per_cluster { j + 1 } else { 1 };
            let next = format!("node:{:05}", c * per_cluster + next_j);
            data.edges.push(Edge {
                id: format!("e:ring:{}:{}", c, j),
                source: cur,
                target: next,
                kind: "imports".into(),
                weight: 1.5,
                ..Default::default()
            });
        }
    }

    // Add one inferred cross-community bridge between low-degree leaf nodes.
    data.edges.push(Edge {
        id: "e:bridge".into(),
        source: "node:00001".into(),
        target: "node:00501".into(),
        kind: "calls".into(),
        weight: 1.0,
        meta: json!({ "confidence": "INFERRED" }),
        ..Default::default()
    });
    data.notes.insert(
        "note:1".into(),
        Note {
            id: "note:1".into(),
            parent: Some("node:00000".into()),
            text: "root hub note".into(),
            tags: vec!["architecture".into()],
            ..Default::default()
        },
    );

    let g = GraphStore::from_data("scale", "scale", PathBuf::from("."), data, false);

    // 1. Partition invariant: community size sum == N.
    let t0 = Instant::now();
    let part = analyze::community_partition(&g);
    let dt_louvain = t0.elapsed();
    eprintln!("analyze::community_partition 10k nodes took {:?}", dt_louvain);
    let sum_sizes: usize = part.iter().map(|(_, m)| m.len()).sum();
    assert_eq!(sum_sizes, n, "partition must cover all N nodes");

    // 2. Communities, god_nodes, surprising, cycles, shortest_path, explain, scope, summary.
    let comms = analyze::communities(&g, Some(500));
    let comm_sum: usize = comms.iter().map(|c| c["size"].as_u64().unwrap() as usize).sum();
    assert_eq!(comm_sum, n);

    let gods = analyze::god_nodes(&g, Some(20));
    assert_eq!(gods.len(), 20);
    for w in gods.windows(2) {
        assert!(w[0]["score"].as_f64().unwrap() >= w[1]["score"].as_f64().unwrap());
    }

    let bridges = analyze::surprising_connections(&g, Some(10));
    assert!(!bridges.is_empty());

    let cycles = analyze::find_import_cycles(&g, Some(10));
    assert!(!cycles.is_empty());

    // Shortest path across the INFERRED bridge.
    let path = analyze::shortest_path(&g, "node:00000", "node:00500");
    let edges_arr = path["edges"].as_array().unwrap();
    assert_eq!(path["hops"].as_u64().unwrap() as usize, edges_arr.len());
    let expected_conf = if edges_arr.iter().any(|e| e["confidence"] == "INFERRED") {
        "INFERRED"
    } else {
        "EXTRACTED"
    };
    assert_eq!(path["confidence"], expected_conf);
    assert_eq!(path["confidence"], "INFERRED");

    let ex = analyze::explain(&g, "N-00000");
    assert_eq!(ex["id"], "node:00000");
    assert_eq!(ex["notes"], 1);

    let sc = analyze::scope(&g, &[json!({ "id": "node:00000", "score": 10.0 })], Some(1), Some(40));
    assert!(sc["nodes"].as_array().unwrap().len() <= 40);

    let sum = analyze::summary(&g, None, None, None, None);
    assert_eq!(sum["nodes"], n);

    // 3. Export formats on a moderate store stay deterministic and valid.
    for fmt in ["json", "svg", "html", "graphml", "cypher", "wiki", "obsidian"] {
        let r1 = export::render(&g, fmt);
        let r2 = export::render(&g, fmt);
        assert_eq!(r1, r2, "export format {} not deterministic", fmt);
        assert!(!r1.body.is_empty());
    }
    let json_val: Value = serde_json::from_str(&export::render(&g, "json").body).unwrap();
    assert_eq!(json_val["nodes"].as_array().unwrap().len(), n);
    let wiki = export::markdown_files(&g, "wiki");
    let obs = export::markdown_files(&g, "obsidian");
    assert!(wiki.contains_key("index.md"));
    assert!(obs["index.md"].starts_with("---\n"));
}
