//! Stage 2: index completion over the unpacked nodeChanges.
//!
//! Builds parent/path/depth, absolute bounding boxes (composing ancestor
//! transforms), a text index, component/variable/style tables, a canvas
//! outline, and exclusion candidates (dummy / duplicate / invisible /
//! internal-canvas — marked and listed, never deleted here).

use anyhow::Result;
use kiwi_schema::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

fn get<'a>(v: &'a Value, field: &str) -> Option<&'a Value<'a>> {
    match v {
        Value::Object(_, fields) => fields.get(field),
        _ => None,
    }
}

fn as_str<'a>(v: Option<&'a Value>) -> Option<&'a str> {
    match v {
        Some(Value::String(s)) => Some(s),
        Some(Value::Enum(_, s)) => Some(s),
        _ => None,
    }
}

fn as_f64(v: Option<&Value>) -> f64 {
    match v {
        Some(Value::Float(f)) => *f as f64,
        Some(Value::Int(n)) => *n as f64,
        Some(Value::UInt(n)) => *n as f64,
        _ => 0.0,
    }
}

fn guid_str(v: Option<&Value>) -> Option<String> {
    let g = v?;
    let session = match get(g, "sessionID") {
        Some(Value::UInt(n)) => *n as i64,
        Some(Value::Int(n)) => *n as i64,
        _ => return None,
    };
    let local = match get(g, "localID") {
        Some(Value::UInt(n)) => *n as i64,
        Some(Value::Int(n)) => *n as i64,
        _ => return None,
    };
    Some(format!("{}:{}", session, local))
}

#[derive(Clone, Copy)]
struct Mat {
    m00: f64,
    m01: f64,
    m02: f64,
    m10: f64,
    m11: f64,
    m12: f64,
}

impl Mat {
    fn identity() -> Self {
        Mat { m00: 1.0, m01: 0.0, m02: 0.0, m10: 0.0, m11: 1.0, m12: 0.0 }
    }
    fn mul(&self, o: &Mat) -> Mat {
        Mat {
            m00: self.m00 * o.m00 + self.m01 * o.m10,
            m01: self.m00 * o.m01 + self.m01 * o.m11,
            m02: self.m00 * o.m02 + self.m01 * o.m12 + self.m02,
            m10: self.m10 * o.m00 + self.m11 * o.m10,
            m11: self.m10 * o.m01 + self.m11 * o.m11,
            m12: self.m10 * o.m02 + self.m11 * o.m12 + self.m12,
        }
    }
    fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.m00 * x + self.m01 * y + self.m02, self.m10 * x + self.m11 * y + self.m12)
    }
}

fn local_mat(node: &Value) -> Mat {
    match get(node, "transform") {
        Some(t) => Mat {
            m00: as_f64(get(t, "m00")),
            m01: as_f64(get(t, "m01")),
            m02: as_f64(get(t, "m02")),
            m10: as_f64(get(t, "m10")),
            m11: as_f64(get(t, "m11")),
            m12: as_f64(get(t, "m12")),
        },
        None => Mat::identity(),
    }
}

#[derive(Default)]
pub struct IndexStats {
    pub indexed: usize,
    pub text_entries: usize,
    pub symbols: usize,
    pub variables: usize,
    pub candidates: BTreeMap<String, usize>,
}

struct Entry {
    id: String,
    parent: Option<String>,
    position: String,
    name: String,
    node_type: String,
    visible: bool,
    size: (f64, f64),
    local: Mat,
    node_idx: usize,
}

pub fn build_index(nodes: &[Value], out_dir: &Path) -> Result<IndexStats> {
    let mut entries: Vec<Entry> = Vec::with_capacity(nodes.len());
    let mut by_id: HashMap<String, usize> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        let id = guid_str(get(node, "guid")).unwrap_or_else(|| format!("?:{}", i));
        let parent_index = get(node, "parentIndex");
        let parent = parent_index.and_then(|p| guid_str(get(p, "guid")));
        let position = parent_index
            .and_then(|p| as_str(get(p, "position")))
            .unwrap_or("")
            .to_string();
        let size = match get(node, "size") {
            Some(s) => (as_f64(get(s, "x")), as_f64(get(s, "y"))),
            None => (0.0, 0.0),
        };
        by_id.insert(id.clone(), entries.len());
        entries.push(Entry {
            id,
            parent,
            position,
            name: as_str(get(node, "name")).unwrap_or("").to_string(),
            node_type: as_str(get(node, "type")).unwrap_or("").to_string(),
            visible: !matches!(get(node, "visible"), Some(Value::Bool(false))),
            size,
            local: local_mat(node),
            node_idx: i,
        });
    }

    // Children per parent, sorted by fractional position string.
    let mut children: HashMap<String, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        match &e.parent {
            Some(p) if by_id.contains_key(p) => children.entry(p.clone()).or_default().push(i),
            _ => roots.push(i),
        }
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| entries[*a].position.cmp(&entries[*b].position));
    }

    // DFS: depth, path, canvas, absolute transform, subtree size.
    let n = entries.len();
    let mut depth = vec![0usize; n];
    let mut path = vec![String::new(); n];
    let mut canvas = vec![String::new(); n];
    let mut abs = vec![Mat::identity(); n];
    let mut subtree = vec![1usize; n];
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut stack: Vec<(usize, usize, String, String, Mat)> = roots
        .iter()
        .map(|&r| (r, 0, entries[r].name.clone(), String::new(), Mat::identity()))
        .collect();
    while let Some((i, d, p, cv, parent_abs)) = stack.pop() {
        depth[i] = d;
        path[i] = p;
        let my_canvas = if entries[i].node_type == "CANVAS" {
            entries[i].name.clone()
        } else {
            cv
        };
        canvas[i] = my_canvas.clone();
        abs[i] = parent_abs.mul(&entries[i].local);
        order.push(i);
        if let Some(kids) = children.get(&entries[i].id) {
            for &k in kids.iter().rev() {
                let kp = if path[i].is_empty() {
                    entries[k].name.clone()
                } else {
                    format!("{} / {}", path[i], entries[k].name)
                };
                stack.push((k, d + 1, kp, my_canvas.clone(), abs[i]));
            }
        }
    }
    for &i in order.iter().rev() {
        if let Some(p) = &entries[i].parent {
            if let Some(&pi) = by_id.get(p) {
                subtree[pi] += subtree[i];
            }
        }
    }

    let mut stats = IndexStats { indexed: n, ..Default::default() };

    // index.jsonl
    {
        let out = File::create(out_dir.join("index.jsonl"))?;
        let mut w = BufWriter::with_capacity(1 << 20, out);
        for i in 0..n {
            let e = &entries[i];
            let (wdt, hgt) = e.size;
            let corners = [(0.0, 0.0), (wdt, 0.0), (0.0, hgt), (wdt, hgt)];
            let pts: Vec<(f64, f64)> = corners.iter().map(|&(x, y)| abs[i].apply(x, y)).collect();
            let min_x = pts.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
            let min_y = pts.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
            let max_x = pts.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
            let max_y = pts.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
            let line = serde_json::json!({
                "id": e.id,
                "parentId": e.parent,
                "position": e.position,
                "name": e.name,
                "type": e.node_type,
                "depth": depth[i],
                "path": path[i],
                "canvas": canvas[i],
                "visible": e.visible,
                "childCount": children.get(&e.id).map(|c| c.len()).unwrap_or(0),
                "subtreeCount": subtree[i],
                "size": {"x": wdt, "y": hgt},
                "absoluteBoundingBox": {"x": min_x, "y": min_y, "width": max_x - min_x, "height": max_y - min_y},
            });
            writeln!(w, "{}", line)?;
        }
        w.flush()?;
    }

    // text.jsonl
    {
        let out = File::create(out_dir.join("text.jsonl"))?;
        let mut w = BufWriter::with_capacity(1 << 20, out);
        for i in 0..n {
            let node = &nodes[entries[i].node_idx];
            if let Some(td) = get(node, "textData") {
                if let Some(chars) = as_str(get(td, "characters")) {
                    let font = get(node, "fontName");
                    let line = serde_json::json!({
                        "id": entries[i].id,
                        "path": path[i],
                        "canvas": canvas[i],
                        "characters": chars,
                        "fontFamily": font.and_then(|f| as_str(get(f, "family"))),
                        "fontStyle": font.and_then(|f| as_str(get(f, "style"))),
                        "fontSize": as_f64(get(node, "fontSize")),
                    });
                    writeln!(w, "{}", line)?;
                    stats.text_entries += 1;
                }
            }
        }
        w.flush()?;
    }

    // components.json: symbols + instance counts, variables, styles
    {
        let mut instance_count: HashMap<String, usize> = HashMap::new();
        for node in nodes {
            if let Some(sd) = get(node, "symbolData") {
                if let Some(sid) = guid_str(get(sd, "symbolID")) {
                    *instance_count.entry(sid).or_default() += 1;
                }
            }
        }
        let mut symbols = Vec::new();
        let mut variables = Vec::new();
        let mut styles = Vec::new();
        for i in 0..n {
            let e = &entries[i];
            let node = &nodes[e.node_idx];
            match e.node_type.as_str() {
                "SYMBOL" => symbols.push(serde_json::json!({
                    "id": e.id, "name": e.name, "path": path[i],
                    "instanceCount": instance_count.get(&e.id).copied().unwrap_or(0),
                })),
                "VARIABLE" | "VARIABLE_SET" => variables.push(serde_json::json!({
                    "id": e.id, "name": e.name, "type": e.node_type,
                    "resolvedType": as_str(get(node, "variableResolvedType")),
                })),
                _ => {}
            }
            if let Some(st) = as_str(get(node, "styleType")) {
                styles.push(serde_json::json!({
                    "id": e.id, "name": e.name, "styleType": st, "path": path[i],
                }));
            }
        }
        stats.symbols = symbols.len();
        stats.variables = variables.len();
        let doc = serde_json::json!({
            "symbols": symbols,
            "variables": variables,
            "styles": styles,
            "librarySymbolRefs": instance_count.iter()
                .filter(|(id, _)| !by_id.contains_key(*id))
                .map(|(id, c)| serde_json::json!({"symbolId": id, "instanceCount": c}))
                .collect::<Vec<_>>(),
        });
        std::fs::write(out_dir.join("components.json"), serde_json::to_string_pretty(&doc)?)?;
    }

    // outline.json: canvases with top-level frames
    {
        let mut canvases = Vec::new();
        for i in 0..n {
            if entries[i].node_type != "CANVAS" {
                continue;
            }
            let frames: Vec<_> = children
                .get(&entries[i].id)
                .map(|kids| {
                    kids.iter()
                        .map(|&k| {
                            serde_json::json!({
                                "id": entries[k].id, "name": entries[k].name,
                                "type": entries[k].node_type,
                                "size": {"x": entries[k].size.0, "y": entries[k].size.1},
                                "subtreeCount": subtree[k],
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            canvases.push(serde_json::json!({
                "id": entries[i].id, "name": entries[i].name,
                "subtreeCount": subtree[i], "topLevel": frames,
            }));
        }
        std::fs::write(
            out_dir.join("outline.json"),
            serde_json::to_string_pretty(&serde_json::json!({"canvases": canvases}))?,
        )?;
    }

    // candidates.jsonl: exclusion candidates, marked only
    {
        let mut seen_sibling: HashMap<String, String> = HashMap::new();
        let out = File::create(out_dir.join("candidates.jsonl"))?;
        let mut w = BufWriter::with_capacity(1 << 20, out);
        for i in 0..n {
            let e = &entries[i];
            let mut reasons: Vec<&str> = Vec::new();
            if !e.visible {
                reasons.push("invisible");
            }
            if canvas[i] == "Internal Only Canvas" {
                reasons.push("internal-canvas");
            }
            let lower = e.name.to_lowercase();
            if ["dummy", "deprecated", "廢棄", "placeholder"]
                .iter()
                .any(|k| lower.contains(k))
            {
                reasons.push("name-keyword");
            }
            let dup_key = format!(
                "{}|{}|{}|{:.2}x{:.2}|{:.2},{:.2}",
                e.parent.clone().unwrap_or_default(),
                e.node_type,
                e.name,
                e.size.0,
                e.size.1,
                e.local.m02,
                e.local.m12
            );
            if seen_sibling.insert(dup_key, e.id.clone()).is_some() {
                reasons.push("duplicate-sibling");
            }
            if !reasons.is_empty() {
                for r in &reasons {
                    *stats.candidates.entry(r.to_string()).or_default() += 1;
                }
                let line = serde_json::json!({
                    "id": e.id, "name": e.name, "type": e.node_type,
                    "path": path[i], "reasons": reasons,
                });
                writeln!(w, "{}", line)?;
            }
        }
        w.flush()?;
    }

    Ok(stats)
}
