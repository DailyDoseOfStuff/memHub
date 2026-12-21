//! Deterministic graph exporters: JSON, SVG, standalone interactive HTML,
//! GraphML, Cypher, Markdown wiki, and Obsidian vault files.
//!
//! Ported from `server/src/export.js`. Identical stores always produce
//! byte-identical outputs so exports can be committed or diffed.

use crate::analyze;
use crate::model::Node;
use crate::store::GraphStore;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::TAU;
use std::fmt::Write as _;

pub const TYPE_COLORS: &[(&str, &str)] = &[
    ("project", "#7aa2ff"),
    ("file", "#59d0a8"),
    ("function", "#ffd166"),
    ("variable", "#c792ea"),
    ("concept", "#89ddff"),
    ("decision", "#ff8fa3"),
    ("note", "#b8c1d9"),
    ("session", "#ffa94d"),
];
pub const DEFAULT_COLOR: &str = "#a0aec0";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportResult {
    pub content_type: String,
    pub body: String,
}

/// Color hex for a node type, falling back to [`DEFAULT_COLOR`].
pub fn color_of(kind: &str) -> &'static str {
    for &(k, v) in TYPE_COLORS {
        if k == kind {
            return v;
        }
    }
    DEFAULT_COLOR
}

#[inline]
fn escape_xml(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[inline]
fn cypher_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('\'');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            _ => out.push(ch),
        }
    }
    out.push('\'');
    out
}

#[inline]
fn fmt1(v: f64) -> String {
    let clean = if (v * 10.0).round() == 0.0 { 0.0 } else { v };
    format!("{:.1}", clean)
}

#[inline]
fn fmt_num(v: f64) -> String {
    if !v.is_finite() {
        return "1".to_string();
    }
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{}", v)
    }
}

#[inline]
fn node_label(n: &Node) -> &str {
    if n.label.is_empty() {
        &n.id
    } else {
        &n.label
    }
}

#[inline]
fn node_type(n: &Node) -> &str {
    if n.kind.is_empty() {
        "concept"
    } else {
        &n.kind
    }
}

struct ClusterLayout {
    pos_order: Vec<(String, [f64; 2])>,
    pos_map: HashMap<String, [f64; 2]>,
    centers: HashMap<String, [f64; 2]>,
    partition: Vec<(String, Vec<String>)>,
}

fn cluster_layout(g: &GraphStore) -> ClusterLayout {
    let mut partition = analyze::community_partition(g);
    partition.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut pos_order = Vec::with_capacity(g.data.nodes.len());
    let mut pos_map = HashMap::with_capacity(g.data.nodes.len());
    let mut centers = HashMap::with_capacity(partition.len());
    let r_ring = 460.0f64;
    let total_comms = partition.len().max(1) as f64;

    for (i, (key, members)) in partition.iter().enumerate() {
        let angle = (i as f64 / total_comms) * TAU;
        let cx = if partition.len() == 1 {
            0.0
        } else {
            angle.cos() * r_ring
        };
        let cy = if partition.len() == 1 {
            0.0
        } else {
            angle.sin() * r_ring
        };
        centers.insert(key.clone(), [cx, cy]);

        let local_r = (14.0 + (members.len() as f64).sqrt() * 10.0).min(190.0);
        let mut sorted_members = members.clone();
        sorted_members.sort();
        let m_len = sorted_members.len().max(1) as f64;
        for (j, id) in sorted_members.into_iter().enumerate() {
            let a = (j as f64 / m_len) * TAU + i as f64;
            let rr = if members.len() == 1 {
                0.0
            } else {
                local_r * (0.55 + 0.45 * ((j % 5) as f64 / 4.0))
            };
            let pt = [cx + a.cos() * rr, cy + a.sin() * rr];
            pos_map.insert(id.clone(), pt);
            pos_order.push((id, pt));
        }
    }

    ClusterLayout {
        pos_order,
        pos_map,
        centers,
        partition,
    }
}

fn degree_map(g: &GraphStore) -> HashMap<&str, usize> {
    let mut d: HashMap<&str, usize> = HashMap::with_capacity(g.data.nodes.len());
    for e in &g.data.edges {
        *d.entry(e.source.as_str()).or_insert(0) += 1;
        *d.entry(e.target.as_str()).or_insert(0) += 1;
    }
    d
}

/// Deterministic clustered SVG rendering of the graph.
pub fn to_svg(g: &GraphStore) -> String {
    let layout = cluster_layout(g);
    let deg = degree_map(g);
    let mut out = String::with_capacity(1024 + g.data.nodes.len() * 96);

    out.push_str(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"-640 -640 1280 1280\" width=\"1280\" height=\"1280\" font-family=\"ui-sans-serif,system-ui,sans-serif\">\n",
    );
    out.push_str("<rect x=\"-640\" y=\"-640\" width=\"1280\" height=\"1280\" fill=\"#0b0f17\"/>\n");
    out.push_str("<g stroke=\"#2a3550\" stroke-width=\"0.6\" opacity=\"0.5\">\n");

    for e in &g.data.edges {
        let (Some(a), Some(b)) = (
            layout.pos_map.get(e.source.as_str()),
            layout.pos_map.get(e.target.as_str()),
        ) else {
            continue;
        };
        let _ = writeln!(
            out,
            "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\"/>",
            fmt1(a[0]),
            fmt1(a[1]),
            fmt1(b[0]),
            fmt1(b[1])
        );
    }
    out.push_str("</g>\n");

    for (key, _) in &layout.partition {
        if let Some(p) = layout.centers.get(key) {
            let _ = writeln!(
                out,
                "<circle cx=\"{}\" cy=\"{}\" r=\"200\" fill=\"none\" stroke=\"#24304a\" stroke-dasharray=\"4 8\"/>",
                fmt1(p[0]),
                fmt1(p[1])
            );
        }
    }

    for (id, p) in &layout.pos_order {
        let (label, kind) = match g.data.nodes.get(id.as_str()) {
            Some(n) => (node_label(n), node_type(n)),
            None => (id.as_str(), "concept"),
        };
        let d = deg.get(id.as_str()).copied().unwrap_or(0).max(1) as f64;
        let r = (1.8 + d.sqrt() * 0.5).min(7.0);
        let _ = writeln!(
            out,
            "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{}\" opacity=\"0.9\"><title>{} ({})</title></circle>",
            fmt1(p[0]),
            fmt1(p[1]),
            fmt1(r),
            color_of(kind),
            escape_xml(label),
            escape_xml(kind)
        );
    }

    let top = analyze::god_nodes(g, Some(12));
    let mut seen_labels: HashSet<&str> = HashSet::new();
    for g_node in &top {
        let Some(id) = g_node.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        if !seen_labels.insert(id) {
            continue;
        }
        let Some(p) = layout.pos_map.get(id) else {
            continue;
        };
        let label = g
            .data
            .nodes
            .get(id)
            .map(node_label)
            .unwrap_or(id);
        let _ = writeln!(
            out,
            "<text x=\"{}\" y=\"{}\" fill=\"#dbe4ff\" font-size=\"11\">{}</text>",
            fmt1(p[0] + 8.0),
            fmt1(p[1] + 3.0),
            escape_xml(label)
        );
    }

    let _ = writeln!(
        out,
        "<text x=\"-620\" y=\"-600\" fill=\"#8ea0c0\" font-size=\"16\">memHub graph \u{2014} {} nodes, {} edges, {} communities</text>",
        g.data.nodes.len(),
        g.data.edges.len(),
        layout.partition.len()
    );
    out.push_str("</svg>");
    out
}

/// Standalone interactive HTML export with embedded SVG and filter/inspector script.
pub fn to_html(g: &GraphStore) -> String {
    let svg = to_svg(g);
    let mut data: BTreeMap<String, Value> = BTreeMap::new();
    for g_node in analyze::god_nodes(g, Some(400)) {
        let Some(id) = g_node.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let (label, kind, meta) = match g.data.nodes.get(id) {
            Some(n) => (
                node_label(n),
                node_type(n),
                if n.meta.is_null() {
                    json!({})
                } else {
                    n.meta.clone()
                },
            ),
            None => (id, "concept", json!({})),
        };
        data.insert(
            id.to_string(),
            json!({ "label": label, "type": kind, "meta": meta }),
        );
    }

    // Escape `<`, `>`, `&`, and line separators so arbitrary metadata cannot break out of `<script>`.
    let raw_json = serde_json::to_string(&data).unwrap_or_else(|_| "{}".to_string());
    let safe_json = raw_json
        .replace('&', "\\u0026")
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");

    let mut legend = String::new();
    for &(kind, color) in TYPE_COLORS {
        let _ = write!(
            legend,
            "<span><i style=\"background:{}\"></i>{}</span>",
            color,
            escape_xml(kind)
        );
    }

    format!(
        "<!doctype html>\n\
<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\n\
<title>memHub graph</title>\n\
<style>\n\
:root{{color-scheme:dark}}\n\
body{{margin:0;background:#0b0f17;color:#dbe4ff;font:14px/1.45 ui-sans-serif,system-ui,sans-serif}}\n\
header{{display:flex;gap:16px;align-items:center;padding:12px 18px;border-bottom:1px solid #1c2638;flex-wrap:wrap}}\n\
input{{background:#111827;border:1px solid #2a3550;color:#dbe4ff;border-radius:8px;padding:7px 10px;min-width:260px}}\n\
#legend{{display:flex;gap:12px;flex-wrap:wrap;color:#8ea0c0;font-size:12px}}\n\
#legend i{{display:inline-block;width:9px;height:9px;border-radius:50%;margin-right:5px}}\n\
main{{display:grid;grid-template-columns:1fr 320px;height:calc(100vh - 62px)}}\n\
#canvas{{overflow:hidden;display:flex;align-items:center;justify-content:center}}\n\
#canvas svg{{max-width:100%;max-height:100%}}\n\
#side{{border-left:1px solid #1c2638;padding:16px;overflow:auto}}\n\
#side h2{{font-size:15px;margin:0 0 8px}}\n\
#side pre{{white-space:pre-wrap;word-break:break-word;color:#9fb0cc;font-size:12px}}\n\
.hit{{filter:drop-shadow(0 0 6px #ffd166)}}\n\
</style></head>\n\
<body>\n\
<header><strong>memHub</strong><input id=\"q\" placeholder=\"filter by label, type or id\" autocomplete=\"off\"><div id=\"legend\">{legend}</div></header>\n\
<main><div id=\"canvas\">{svg}</div><aside id=\"side\"><h2>Details</h2><pre id=\"detail\">Click a node.</pre></aside></main>\n\
<script>\n\
const DATA={safe_json};\n\
const svg=document.querySelector('#canvas svg');\n\
svg.querySelectorAll('circle[fill]').forEach((el)=>{{\n\
  const title=el.querySelector('title');\n\
  if(!title) return;\n\
  const label=title.textContent.replace(/ \\([^)]*\\)$/,'');\n\
  const id=Object.keys(DATA).find((k)=>DATA[k].label===label)||null;\n\
  if(id) el.dataset.id=id;\n\
  el.style.cursor='pointer';\n\
  el.addEventListener('click',()=>{{ if(!id) return; document.getElementById('detail').textContent=JSON.stringify(DATA[id],null,2); }});\n\
}});\n\
document.getElementById('q').addEventListener('input',(ev)=>{{\n\
  const q=ev.target.value.trim().toLowerCase();\n\
  svg.querySelectorAll('circle[fill]').forEach((el)=>{{\n\
    if(!q){{el.classList.remove('hit');el.style.opacity='0.9';return;}}\n\
    const t=(el.dataset.id||'')+' '+(el.querySelector('title')||{{textContent:''}}).textContent;\n\
    const ok=t.toLowerCase().includes(q);\n\
    el.style.opacity=ok?'1':'0.08';\n\
    el.classList.toggle('hit',ok);\n\
  }});\n\
}});\n\
</script></body></html>"
    )
}

/// Deterministic pretty-printed JSON export containing nodes, edges, notes,
/// communities, and god nodes.
pub fn to_json(g: &GraphStore) -> String {
    let nodes: Vec<Value> = g
        .data
        .nodes
        .iter()
        .map(|(id, n)| {
            json!({
                "id": id,
                "label": node_label(n),
                "type": node_type(n),
                "meta": if n.meta.is_null() { json!({}) } else { n.meta.clone() },
            })
        })
        .collect();

    let edges: Vec<Value> = g
        .data
        .edges
        .iter()
        .map(|e| {
            json!({
                "source": e.source,
                "target": e.target,
                "type": if e.kind.is_empty() { "related" } else { &e.kind },
                "weight": analyze::weight_of(e),
                "confidence": analyze::confidence_of(e),
            })
        })
        .collect();

    let notes: Vec<Value> = g
        .data
        .notes
        .values()
        .map(|n| {
            json!({
                "id": n.id,
                "parent": n.parent,
                "text": n.text,
                "tags": n.tags,
            })
        })
        .collect();

    let payload = json!({
        "nodes": nodes,
        "edges": edges,
        "notes": notes,
        "communities": analyze::communities(g, Some(50)),
        "godNodes": analyze::god_nodes(g, Some(20)),
    });
    serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".to_string())
}

/// Deterministic GraphML XML export.
pub fn to_graphml(g: &GraphStore) -> String {
    let mut out = String::with_capacity(512 + g.data.nodes.len() * 80 + g.data.edges.len() * 96);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<graphml xmlns=\"http://graphml.graphdrawing.org/xmlns\">\n");
    out.push_str("<key id=\"label\" for=\"node\" attr.name=\"label\" attr.type=\"string\"/>\n");
    out.push_str("<key id=\"type\" for=\"node\" attr.name=\"type\" attr.type=\"string\"/>\n");
    out.push_str("<key id=\"etype\" for=\"edge\" attr.name=\"type\" attr.type=\"string\"/>\n");
    out.push_str("<key id=\"weight\" for=\"edge\" attr.name=\"weight\" attr.type=\"double\"/>\n");
    out.push_str("<key id=\"confidence\" for=\"edge\" attr.name=\"confidence\" attr.type=\"string\"/>\n");
    out.push_str("<graph id=\"memhub\" edgedefault=\"directed\">\n");

    for (id, n) in &g.data.nodes {
        let _ = writeln!(
            out,
            "<node id=\"{}\"><data key=\"label\">{}</data><data key=\"type\">{}</data></node>",
            escape_xml(id),
            escape_xml(node_label(n)),
            escape_xml(node_type(n))
        );
    }

    for e in &g.data.edges {
        let kind = if e.kind.is_empty() { "related" } else { &e.kind };
        let _ = writeln!(
            out,
            "<edge source=\"{}\" target=\"{}\"><data key=\"etype\">{}</data><data key=\"weight\">{}</data><data key=\"confidence\">{}</data></edge>",
            escape_xml(&e.source),
            escape_xml(&e.target),
            escape_xml(kind),
            fmt_num(analyze::weight_of(e)),
            escape_xml(analyze::confidence_of(e))
        );
    }

    out.push_str("</graph></graphml>");
    out
}

/// Deterministic Neo4j Cypher statement export.
pub fn to_cypher(g: &GraphStore) -> String {
    let mut out = String::with_capacity(128 + g.data.nodes.len() * 80 + g.data.edges.len() * 120);
    out.push_str("// memHub graph export");

    for (id, n) in &g.data.nodes {
        let _ = write!(
            out,
            "\nMERGE (n:Node {{id:{}}}) SET n.label={}, n.type={};",
            cypher_string(id),
            cypher_string(node_label(n)),
            cypher_string(node_type(n))
        );
    }

    for e in &g.data.edges {
        let kind = if e.kind.is_empty() { "related" } else { &e.kind };
        let _ = write!(
            out,
            "\nMATCH (a:Node {{id:{}}}),(b:Node {{id:{}}}) MERGE (a)-[r:REL {{type:{}}}]->(b) SET r.weight={}, r.confidence={};",
            cypher_string(&e.source),
            cypher_string(&e.target),
            cypher_string(kind),
            fmt_num(analyze::weight_of(e)),
            cypher_string(analyze::confidence_of(e))
        );
    }

    out
}

fn safe_slug(x: &str) -> String {
    let mut out = String::with_capacity(x.len().min(60));
    let mut prev_dash = false;
    for ch in x.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-' {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= 60 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "community".to_string()
    } else {
        trimmed.to_string()
    }
}

fn community_markdown(
    g: &GraphStore,
    key: &str,
    members_list: &[String],
    index: usize,
    obsidian: bool,
    top_gods: &[Value],
) -> String {
    let members: HashSet<&str> = members_list.iter().map(|s| s.as_str()).collect();
    let internal_count = g
        .data
        .edges
        .iter()
        .filter(|e| members.contains(e.source.as_str()) && members.contains(e.target.as_str()))
        .count();

    let mut lines = vec![
        format!("# Community {}: {}", index + 1, key),
        String::new(),
        format!("{} nodes, {} internal edges.", members_list.len(), internal_count),
        String::new(),
    ];

    let comm_gods: Vec<&Value> = top_gods
        .iter()
        .filter(|gd| {
            gd.get("id")
                .and_then(|v| v.as_str())
                .map_or(false, |id| members.contains(id))
        })
        .collect();
    if !comm_gods.is_empty() {
        lines.push("## Hubs".to_string());
        lines.push(String::new());
        for gd in comm_gods {
            let lbl = gd.get("label").and_then(|v| v.as_str()).unwrap_or("");
            let ty = gd.get("type").and_then(|v| v.as_str()).unwrap_or("concept");
            lines.push(format!("- **{}** ({})", lbl, ty));
        }
        lines.push(String::new());
    }

    lines.push("## Members".to_string());
    lines.push(String::new());
    let mut sorted_members = members_list.to_vec();
    sorted_members.sort();
    for id in &sorted_members {
        let (label, kind) = match g.data.nodes.get(id.as_str()) {
            Some(n) => (node_label(n), node_type(n)),
            None => (id.as_str(), "concept"),
        };
        let reference = if obsidian {
            format!("[[{}]]", label)
        } else {
            format!("`{}`", id)
        };
        lines.push(format!("- {} \u{2014} {}", reference, kind));
    }

    let cross: Vec<&_> = g
        .data
        .edges
        .iter()
        .filter(|e| members.contains(e.source.as_str()) != members.contains(e.target.as_str()))
        .take(30)
        .collect();
    if !cross.is_empty() {
        lines.push(String::new());
        lines.push("## Cross-community links".to_string());
        lines.push(String::new());
        for e in cross {
            let a = g
                .data
                .nodes
                .get(e.source.as_str())
                .map(node_label)
                .unwrap_or(e.source.as_str());
            let b = g
                .data
                .nodes
                .get(e.target.as_str())
                .map(node_label)
                .unwrap_or(e.target.as_str());
            let kind = if e.kind.is_empty() { "related" } else { &e.kind };
            lines.push(format!(
                "- {} \u{2014}{}\u{2192} {} ({})",
                a,
                kind,
                b,
                analyze::confidence_of(e)
            ));
        }
    }

    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// Deterministic Markdown file map for `"wiki"` or `"obsidian"` exports.
pub fn markdown_files(g: &GraphStore, format: &str) -> BTreeMap<String, String> {
    let obsidian = format.eq_ignore_ascii_case("obsidian");
    let mut parts = analyze::community_partition(g);
    parts.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| a.0.cmp(&b.0))
    });

    let top_god_10 = analyze::god_nodes(g, Some(10));
    let top_god_20 = analyze::god_nodes(g, Some(20));

    let mut files: BTreeMap<String, String> = BTreeMap::new();
    let mut index_lines = vec![
        "# memHub wiki".to_string(),
        String::new(),
        format!(
            "Generated from {} nodes and {} edges.",
            g.data.nodes.len(),
            g.data.edges.len()
        ),
        String::new(),
        "## Communities".to_string(),
        String::new(),
    ];

    for (i, (key, members)) in parts.iter().enumerate() {
        let safe = safe_slug(key);
        let name = format!("{:02}-{}", i + 1, safe);
        let body = community_markdown(g, key, members, i, obsidian, &top_god_10);
        files.insert(format!("{}.md", name), body);
        index_lines.push(format!(
            "- [{}]({}.md) \u{2014} {} nodes",
            safe,
            name,
            members.len()
        ));
    }

    index_lines.push(String::new());
    index_lines.push("## Hubs".to_string());
    index_lines.push(String::new());
    for gd in &top_god_20 {
        let lbl = gd.get("label").and_then(|v| v.as_str()).unwrap_or("");
        let ty = gd.get("type").and_then(|v| v.as_str()).unwrap_or("concept");
        let sc = gd.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let deg = gd.get("degree").and_then(|v| v.as_u64()).unwrap_or(0);
        index_lines.push(format!(
            "- **{}** ({}) \u{2014} score {}, degree {}",
            lbl,
            ty,
            fmt_num(sc),
            deg
        ));
    }
    let mut index_body = index_lines.join("\n");
    index_body.push('\n');
    files.insert("index.md".to_string(), index_body);

    if obsidian {
        let prefix = "---\ntags:\n  - memhub\ntype: graph-community\n---\n\n";
        for body in files.values_mut() {
            *body = format!("{}{}", prefix, body);
        }
    }

    files
}

/// Render the graph into `"json"`, `"svg"`, `"html"`, `"graphml"`, `"cypher"`,
/// `"wiki"`, or `"obsidian"`. Unknown/empty formats default to `"json"`.
pub fn render(g: &GraphStore, format: &str) -> ExportResult {
    let f = if format.trim().is_empty() {
        "json".to_string()
    } else {
        format.trim().to_ascii_lowercase()
    };
    match f.as_str() {
        "html" => ExportResult {
            content_type: "text/html; charset=utf-8".to_string(),
            body: to_html(g),
        },
        "svg" => ExportResult {
            content_type: "image/svg+xml".to_string(),
            body: to_svg(g),
        },
        "graphml" => ExportResult {
            content_type: "application/xml; charset=utf-8".to_string(),
            body: to_graphml(g),
        },
        "cypher" => ExportResult {
            content_type: "text/plain; charset=utf-8".to_string(),
            body: to_cypher(g),
        },
        "wiki" | "obsidian" => ExportResult {
            content_type: "application/json; charset=utf-8".to_string(),
            body: serde_json::to_string_pretty(&markdown_files(g, &f))
                .unwrap_or_else(|_| "{}".to_string()),
        },
        _ => ExportResult {
            content_type: "application/json; charset=utf-8".to_string(),
            body: to_json(g),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Edge, Note, StoreData};
    use std::path::PathBuf;

    fn sample_store() -> GraphStore {
        let mut data = StoreData::default();
        for (id, kind, label, meta) in [
            ("project:app", "project", "App", json!({})),
            ("file:a", "file", "a.js", json!({ "desc": "core" })),
            ("file:b", "file", "b.js <script>", json!({})),
            ("concept:c", "concept", "O'Brien & Co", json!({})),
        ] {
            data.nodes.insert(
                id.to_string(),
                Node {
                    id: id.to_string(),
                    kind: kind.to_string(),
                    label: label.to_string(),
                    meta,
                    ..Default::default()
                },
            );
        }
        data.edges = vec![
            Edge {
                id: "e1".into(),
                source: "project:app".into(),
                target: "file:a".into(),
                kind: "contains".into(),
                weight: 1.0,
                ..Default::default()
            },
            Edge {
                id: "e2".into(),
                source: "file:a".into(),
                target: "file:b".into(),
                kind: "imports".into(),
                weight: 2.5,
                meta: json!({ "confidence": "INFERRED" }),
                ..Default::default()
            },
            Edge {
                id: "e3".into(),
                source: "file:b".into(),
                target: "concept:c".into(),
                kind: "related".into(),
                weight: 1.0,
                ..Default::default()
            },
        ];
        data.notes.insert(
            "n1".into(),
            Note {
                id: "n1".into(),
                parent: Some("file:a".into()),
                text: "important note".into(),
                tags: vec!["core".into()],
                ..Default::default()
            },
        );
        GraphStore::from_data("exp", "exp", PathBuf::from("."), data, false)
    }

    #[test]
    fn all_export_formats_are_valid_and_deterministic() {
        let g = sample_store();

        for fmt in ["json", "svg", "html", "graphml", "cypher", "wiki", "obsidian"] {
            let a = render(&g, fmt);
            let b = render(&g, fmt);
            assert_eq!(a, b, "format {} must be deterministic", fmt);
            assert!(!a.body.is_empty());
        }

        let json_res = render(&g, "json");
        assert_eq!(json_res.content_type, "application/json; charset=utf-8");
        let parsed: Value = serde_json::from_str(&json_res.body).unwrap();
        assert_eq!(parsed["nodes"].as_array().unwrap().len(), 4);
        assert_eq!(parsed["edges"].as_array().unwrap().len(), 3);
        assert_eq!(parsed["notes"].as_array().unwrap().len(), 1);

        let svg = render(&g, "svg");
        assert_eq!(svg.content_type, "image/svg+xml");
        assert!(svg.body.starts_with("<svg"));
        assert!(svg.body.ends_with("</svg>"));
        assert!(svg.body.contains("O&apos;Brien &amp; Co"));
        assert!(!svg.body.contains("<script>"));

        let html = render(&g, "html");
        assert_eq!(html.content_type, "text/html; charset=utf-8");
        assert!(html.body.starts_with("<!doctype html>"));
        // Embedded JSON escapes `<script>` so it cannot terminate the script block.
        assert!(!html.body.contains("b.js <script>"));

        let gml = render(&g, "graphml");
        assert_eq!(gml.content_type, "application/xml; charset=utf-8");
        assert!(gml.body.contains("<graphml"));
        assert!(gml.body.contains("</graphml>"));
        assert!(gml.body.contains("O&apos;Brien &amp; Co"));

        let cy = render(&g, "cypher");
        assert_eq!(cy.content_type, "text/plain; charset=utf-8");
        assert!(cy.body.contains("MERGE (n:Node"));
        assert!(cy.body.contains("O\\'Brien & Co"));
    }

    #[test]
    fn markdown_wiki_and_obsidian_structures() {
        let g = sample_store();
        let wiki = markdown_files(&g, "wiki");
        let obs = markdown_files(&g, "obsidian");

        assert!(wiki.contains_key("index.md"));
        assert!(wiki.keys().any(|k| k != "index.md" && k.ends_with(".md")));
        assert!(!wiki["index.md"].starts_with("---\n"));
        assert!(obs["index.md"].starts_with("---\ntags:\n  - memhub\ntype: graph-community\n---\n\n"));
        for (k, v) in &obs {
            assert!(v.starts_with("---\n"), "{} missing frontmatter", k);
        }
        let comm_file = obs.iter().find(|(k, _)| k.as_str() != "index.md").unwrap().1;
        assert!(comm_file.contains("[[App]]"));
    }
}
