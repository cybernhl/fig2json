//! Stage 4: code emitters.
//!
//! From a stage-1/2 index bundle generate per-top-level-frame code:
//! Compose Kotlin, Android XML (+res/values/colors.xml) and HTML/CSS.
//! VECTOR nodes become SVG + Android VectorDrawable + Compose
//! ImageVector files under `assets/vectors/` (deduplicated by path),
//! image fills are copied to `assets/images/` with a rename table.
//! Downgrades (gradient/effects/constraints/instance internals) are
//! written as comments in the output, never silently dropped.

use anyhow::{Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

use crate::blobs::parser::{parse_commands, parse_vector_network};
use crate::emit::{color_android_xml, color_compose, color_css, Rgba};

#[derive(Clone, Debug, Default)]
pub struct CodegenOptions {
    /// subset of ["compose", "android-xml", "web"]; empty = all
    pub platforms: Vec<String>,
    /// frame id or exact name; None = all top-level frames
    pub frame: Option<String>,
}

#[derive(Debug, Default)]
pub struct CodegenReport {
    pub frames: usize,
    pub files: Vec<PathBuf>,
    pub vectors_total: usize,
    pub vectors_decoded: usize,
    pub vectors_unique: usize,
    pub images_copied: usize,
    pub downgrades: usize,
}

#[derive(Clone, Default)]
struct Node {
    id: String,
    parent: Option<String>,
    name: String,
    ty: String,
    depth: usize,
    bbox: [f64; 4],
    visible: bool,
    children: Vec<String>,
    // raw fields kept from nodes.jsonl
    fill: Option<Value>,
    stroke: Option<Value>,
    stroke_weight: f64,
    corner_radius: Option<f64>,
    stack_mode: Option<String>,
    stack_spacing: f64,
    pad: [f64; 4], // t r b l
    text: Option<String>,
    font_family: Option<String>,
    font_size: Option<f64>,
    opacity: f64,
    effects: bool,
    symbol_id: Option<String>,
    vector_blob: Option<u64>,
    fill_geom_blob: Option<u64>,
    stroke_geom_blob: Option<u64>,
    image_hash: Option<String>,
    normalized: [f64; 2],
}

fn guid_id(v: &Value) -> Option<String> {
    let g = v.get("guid")?;
    Some(format!(
        "{}:{}",
        g.get("sessionID")?.as_u64()?,
        g.get("localID")?.as_u64()?
    ))
}

fn hash_hex(v: &Value) -> Option<String> {
    let arr = v.as_array()?;
    Some(arr.iter().filter_map(|b| b.as_u64()).map(|b| format!("{b:02x}")).collect())
}

type Bundle = (Vec<Node>, HashMap<String, usize>, HashMap<u64, Vec<u8>>);

fn load_bundle(bundle: &Path) -> Result<Bundle> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut by_id: HashMap<String, usize> = HashMap::new();
    let f = std::fs::File::open(bundle.join("index.jsonl")).context("index.jsonl")?;
    for line in BufReader::new(f).lines() {
        let v: Value = serde_json::from_str(&line?)?;
        let bb = v.get("absoluteBoundingBox");
        let get = |k: &str| bb.and_then(|b| b.get(k)).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let n = Node {
            id: v["id"].as_str().unwrap_or_default().to_string(),
            parent: v.get("parentId").and_then(|p| p.as_str()).map(String::from),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            ty: v["type"].as_str().unwrap_or_default().to_string(),
            depth: v["depth"].as_u64().unwrap_or(0) as usize,
            bbox: [get("x"), get("y"), get("width"), get("height")],
            visible: v["visible"].as_bool().unwrap_or(true),
            opacity: 1.0,
            ..Default::default()
        };
        by_id.insert(n.id.clone(), nodes.len());
        nodes.push(n);
    }
    for i in 0..nodes.len() {
        if let Some(p) = nodes[i].parent.clone() {
            if let Some(&pi) = by_id.get(&p) {
                let id = nodes[i].id.clone();
                nodes[pi].children.push(id);
            }
        }
    }
    // raw fields
    let f = std::fs::File::open(bundle.join("nodes.jsonl")).context("nodes.jsonl")?;
    for line in BufReader::new(f).lines() {
        let v: Value = serde_json::from_str(&line?)?;
        let Some(id) = guid_id(&v) else { continue };
        let Some(&i) = by_id.get(&id) else { continue };
        let n = &mut nodes[i];
        let first_paint = |k: &str| {
            v.get(k)
                .and_then(|a| a.as_array())
                .and_then(|a| a.iter().find(|p| p["visible"].as_bool().unwrap_or(true)).cloned())
        };
        n.fill = first_paint("fillPaints");
        n.stroke = first_paint("strokePaints");
        n.stroke_weight = v["strokeWeight"].as_f64().unwrap_or(0.0);
        n.corner_radius = v["cornerRadius"].as_f64();
        n.stack_mode = v["stackMode"].as_str().map(String::from);
        n.stack_spacing = v["stackSpacing"].as_f64().unwrap_or(0.0);
        let hp = v["stackHorizontalPadding"].as_f64().unwrap_or(0.0);
        let vp = v["stackVerticalPadding"].as_f64().unwrap_or(0.0);
        n.pad = [
            vp,
            v["stackPaddingRight"].as_f64().unwrap_or(hp),
            v["stackPaddingBottom"].as_f64().unwrap_or(vp),
            hp,
        ];
        n.text = v["textData"]["characters"].as_str().map(String::from);
        n.font_family = v["fontName"]["family"].as_str().map(String::from);
        n.font_size = v["fontSize"].as_f64();
        n.opacity = v["opacity"].as_f64().unwrap_or(1.0);
        n.effects = v.get("effects").and_then(|e| e.as_array()).is_some_and(|a| !a.is_empty());
        n.symbol_id = v["symbolData"]["symbolID"].as_object().map(|_| {
            let s = &v["symbolData"]["symbolID"];
            format!("{}:{}", s["sessionID"].as_u64().unwrap_or(0), s["localID"].as_u64().unwrap_or(0))
        });
        if let Some(vd) = v.get("vectorData") {
            n.vector_blob = vd["vectorNetworkBlob"].as_u64();
            n.normalized = [
                vd["normalizedSize"]["x"].as_f64().unwrap_or(n.bbox[2]),
                vd["normalizedSize"]["y"].as_f64().unwrap_or(n.bbox[3]),
            ];
        }
        let geom = |k: &str| {
            v.get(k)
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
                .and_then(|g| g["commandsBlob"].as_u64())
        };
        n.fill_geom_blob = geom("fillGeometry");
        n.stroke_geom_blob = geom("strokeGeometry");
        if let Some(p) = &n.fill {
            if p["type"].as_str() == Some("IMAGE") {
                n.image_hash = p["image"]["hash"].as_array().map(|_| hash_hex(&p["image"]["hash"]).unwrap_or_default());
            }
        }
    }
    let mut blobs = HashMap::new();
    if let Ok(f) = std::fs::File::open(bundle.join("blobs.jsonl")) {
        for line in BufReader::new(f).lines() {
            let v: Value = serde_json::from_str(&line?)?;
            if let (Some(idx), Some(b64)) = (v["index"].as_u64(), v["bytesBase64"].as_str()) {
                if let Ok(bytes) = STANDARD.decode(b64) {
                    blobs.insert(idx, bytes);
                }
            }
        }
    }
    Ok((nodes, by_id, blobs))
}

// ---------- naming ----------
pub fn snake_case(s: &str) -> String {
    let mut out = String::new();
    let mut last_us = true;
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            if c.is_ascii_uppercase() && !last_us && !out.is_empty() {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
            last_us = false;
        } else if !last_us {
            out.push('_');
            last_us = true;
        }
    }
    let out = out.trim_matches('_').to_string();
    if out.is_empty() || out.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("fig_{out}")
    } else {
        out
    }
}

pub fn pascal_case(s: &str) -> String {
    snake_case(s)
        .split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_ascii_uppercase().to_string() + c.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn fmt_num(v: f64) -> String {
    if (v - v.round()).abs() < 0.005 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn paint_rgba(p: &Value) -> Option<Rgba> {
    if p["type"].as_str() != Some("SOLID") {
        return None;
    }
    let c = &p["color"];
    Some(Rgba {
        r: c["r"].as_f64()?,
        g: c["g"].as_f64()?,
        b: c["b"].as_f64()?,
        a: c["a"].as_f64().unwrap_or(1.0) * p["opacity"].as_f64().unwrap_or(1.0),
    })
}

// ---------- vector path ----------
/// commands JSON array -> SVG path data
pub fn commands_to_path(cmds: &Value) -> Option<String> {
    let arr = cmds.as_array()?;
    let mut out = String::new();
    let mut i = 0;
    while i < arr.len() {
        let cmd = arr[i].as_str()?;
        i += 1;
        let n = match cmd {
            "Z" => 0,
            "M" | "L" => 2,
            "Q" => 4,
            "C" => 6,
            _ => return None,
        };
        if i + n > arr.len() {
            return None;
        }
        out.push_str(cmd);
        for k in 0..n {
            out.push(' ');
            out.push_str(&fmt_num(arr[i + k].as_f64()?));
        }
        i += n;
    }
    Some(out)
}

/// vector network JSON -> SVG path data (regions/loops, else segments)
pub fn network_to_path(net: &Value) -> Option<String> {
    let verts = net["vertices"].as_array()?;
    let segs = net["segments"].as_array()?;
    let pt = |vi: u64| -> Option<(f64, f64)> {
        let v = verts.get(vi as usize)?;
        Some((v["x"].as_f64()?, v["y"].as_f64()?))
    };
    let seg_path = |si: usize, reverse: bool, started: bool| -> Option<String> {
        let s = segs.get(si)?;
        let (sv, ev) = (s["start"]["vertex"].as_u64()?, s["end"]["vertex"].as_u64()?);
        let (sx, sy) = pt(sv)?;
        let (ex, ey) = pt(ev)?;
        let (sdx, sdy) = (s["start"]["dx"].as_f64().unwrap_or(0.0), s["start"]["dy"].as_f64().unwrap_or(0.0));
        let (edx, edy) = (s["end"]["dx"].as_f64().unwrap_or(0.0), s["end"]["dy"].as_f64().unwrap_or(0.0));
        let mut out = String::new();
        if !reverse {
            if !started {
                out.push_str(&format!("M {} {}", fmt_num(sx), fmt_num(sy)));
            }
            if sdx == 0.0 && sdy == 0.0 && edx == 0.0 && edy == 0.0 {
                out.push_str(&format!("L {} {}", fmt_num(ex), fmt_num(ey)));
            } else {
                out.push_str(&format!(
                    "C {} {} {} {} {} {}",
                    fmt_num(sx + sdx), fmt_num(sy + sdy),
                    fmt_num(ex + edx), fmt_num(ey + edy),
                    fmt_num(ex), fmt_num(ey)
                ));
            }
        } else {
            if !started {
                out.push_str(&format!("M {} {}", fmt_num(ex), fmt_num(ey)));
            }
            if sdx == 0.0 && sdy == 0.0 && edx == 0.0 && edy == 0.0 {
                out.push_str(&format!("L {} {}", fmt_num(sx), fmt_num(sy)));
            } else {
                out.push_str(&format!(
                    "C {} {} {} {} {} {}",
                    fmt_num(ex + edx), fmt_num(ey + edy),
                    fmt_num(sx + sdx), fmt_num(sy + sdy),
                    fmt_num(sx), fmt_num(sy)
                ));
            }
        }
        Some(out)
    };
    let mut out = String::new();
    let regions = net["regions"].as_array().cloned().unwrap_or_default();
    if regions.is_empty() {
        for si in 0..segs.len() {
            out.push_str(&seg_path(si, false, false)?);
        }
        return Some(out);
    }
    for region in &regions {
        for lp in region["loops"].as_array().cloned().unwrap_or_default() {
            let idx: Vec<usize> = lp["segments"]
                .as_array()
                .map(|a| a.iter().filter_map(|v| v.as_u64().map(|x| x as usize)).collect())
                .unwrap_or_default();
            // walk loop, reversing segments whose start != current point
            let mut cur: Option<(f64, f64)> = None;
            for &si in &idx {
                let s = segs.get(si)?;
                let (sx, sy) = pt(s["start"]["vertex"].as_u64()?)?;
                let (ex, ey) = pt(s["end"]["vertex"].as_u64()?)?;
                let reverse = match cur {
                    None => false,
                    Some((cx, cy)) => (cx - sx).abs() + (cy - sy).abs() > (cx - ex).abs() + (cy - ey).abs(),
                };
                out.push_str(&seg_path(si, reverse, cur.is_some())?);
                cur = Some(if reverse { (sx, sy) } else { (ex, ey) });
            }
            out.push('Z');
        }
    }
    Some(out)
}

fn node_path(n: &Node, blobs: &HashMap<u64, Vec<u8>>) -> Option<String> {
    for blob_idx in [n.fill_geom_blob, n.stroke_geom_blob].into_iter().flatten() {
        if let Some(bytes) = blobs.get(&blob_idx) {
            if let Some(cmds) = parse_commands(bytes) {
                if let Some(p) = commands_to_path(&cmds) {
                    if !p.is_empty() {
                        return Some(p);
                    }
                }
            }
        }
    }
    let bytes = blobs.get(&n.vector_blob?)?;
    let net = parse_vector_network(bytes)?;
    network_to_path(&net)
}

/// SVG path data (M/L/Q/C/Z absolute) -> Compose PathBuilder DSL lines
pub fn path_to_compose_dsl(path: &str) -> String {
    let mut out = String::new();
    let mut chars = path.chars().peekable();
    let mut cmd = ' ';
    let mut nums: Vec<f64> = Vec::new();
    let flush = |cmd: char, nums: &[f64], out: &mut String| {
        let f = |v: f64| format!("{}f", fmt_num(v));
        match cmd {
            'M' if nums.len() >= 2 => out.push_str(&format!("            moveTo({}, {})\n", f(nums[0]), f(nums[1]))),
            'L' if nums.len() >= 2 => out.push_str(&format!("            lineTo({}, {})\n", f(nums[0]), f(nums[1]))),
            'Q' if nums.len() >= 4 => out.push_str(&format!(
                "            quadraticBezierTo({}, {}, {}, {})\n", f(nums[0]), f(nums[1]), f(nums[2]), f(nums[3]))),
            'C' if nums.len() >= 6 => out.push_str(&format!(
                "            curveTo({}, {}, {}, {}, {}, {})\n", f(nums[0]), f(nums[1]), f(nums[2]), f(nums[3]), f(nums[4]), f(nums[5]))),
            'Z' => out.push_str("            close()\n"),
            _ => {}
        }
    };
    while let Some(c) = chars.next() {
        if c.is_ascii_alphabetic() {
            flush(cmd, &nums, &mut out);
            nums.clear();
            cmd = c;
            if cmd == 'Z' {
                flush(cmd, &nums, &mut out);
                cmd = ' ';
            }
        } else if c == '-' || c == '.' || c.is_ascii_digit() {
            let mut tok = String::new();
            tok.push(c);
            while let Some(&nc) = chars.peek() {
                if nc.is_ascii_digit() || nc == '.' {
                    tok.push(nc);
                    chars.next();
                } else {
                    break;
                }
            }
            if let Ok(v) = tok.parse::<f64>() {
                nums.push(v);
            }
        }
    }
    flush(cmd, &nums, &mut out);
    out
}

// ---------- renderers ----------
struct Ctx<'a> {
    nodes: &'a [Node],
    by_id: &'a HashMap<String, usize>,
    downgrades: usize,
}

impl Ctx<'_> {
    fn downgrade_note(&mut self, n: &Node) -> Vec<String> {
        let mut notes = Vec::new();
        if let Some(p) = &n.fill {
            if p["type"].as_str() != Some("SOLID") && p["type"].as_str() != Some("IMAGE") {
                notes.push(format!("fill {} not emitted (gradient/pattern)", p["type"].as_str().unwrap_or("?")));
            }
        }
        if n.effects {
            notes.push("effects (shadow/blur) not emitted".into());
        }
        if n.symbol_id.is_some() {
            notes.push(format!("INSTANCE of {}: internals not expanded", n.symbol_id.as_deref().unwrap_or("")));
        }
        self.downgrades += notes.len();
        notes
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}
fn esc_kt(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('$', "\\$").replace('\n', "\\n")
}

impl Ctx<'_> {
    fn compose(&mut self, id: &str, parent_bbox: [f64; 4], indent: usize, out: &mut String) {
        let n = self.nodes[self.by_id[id]].clone();
        let pad = "    ".repeat(indent);
        for note in self.downgrade_note(&n) {
            out.push_str(&format!("{pad}// downgrade: {note}\n"));
        }
        if !n.visible {
            out.push_str(&format!("{pad}// invisible node {} ({})\n", n.name, n.id));
            return;
        }
        let (w, h) = (n.bbox[2], n.bbox[3]);
        let (ox, oy) = (n.bbox[0] - parent_bbox[0], n.bbox[1] - parent_bbox[1]);
        let mut mods = vec![format!("Modifier.size({}.dp, {}.dp)", fmt_num(w), fmt_num(h))];
        if ox != 0.0 || oy != 0.0 {
            mods.push(format!(".offset({}.dp, {}.dp)", fmt_num(ox), fmt_num(oy)));
        }
        if n.ty != "TEXT" {
          if let Some(c) = n.fill.as_ref().and_then(paint_rgba) {
            let shape = match n.corner_radius {
                Some(r) if r > 0.0 => format!(", RoundedCornerShape({}.dp)", fmt_num(r)),
                _ => String::new(),
            };
            mods.push(format!(".background(Color({}){shape})", color_compose(c)));
          }
        }
        if n.opacity != 1.0 {
            mods.push(format!(".alpha({})", fmt_num(n.opacity)));
        }
        let modifier = mods.concat();
        if n.ty == "TEXT" {
            let color = n.fill.as_ref().and_then(paint_rgba)
                .map(|c| format!(", color = Color({})", color_compose(c)))
                .unwrap_or_default();
            let fs = n.font_size.map(|s| format!(", fontSize = {}.sp", fmt_num(s))).unwrap_or_default();
            out.push_str(&format!(
                "{pad}Text(\"{}\", modifier = {modifier}{fs}{color}) // {}\n",
                esc_kt(n.text.as_deref().unwrap_or(&n.name)), n.id
            ));
            return;
        }
        let container = match n.stack_mode.as_deref() {
            Some("HORIZONTAL") => "Row",
            Some("VERTICAL") => "Column",
            _ => "Box",
        };
        let extra = if container != "Box" {
            let mut e = String::new();
            if n.stack_spacing != 0.0 {
                let arr = if container == "Row" { "horizontalArrangement" } else { "verticalArrangement" };
                e.push_str(&format!(", {arr} = Arrangement.spacedBy({}.dp)", fmt_num(n.stack_spacing)));
            }
            if n.pad.iter().any(|p| *p != 0.0) {
                e.push_str(&format!(
                    ", modifier = {modifier}.padding(start = {}.dp, top = {}.dp, end = {}.dp, bottom = {}.dp)",
                    fmt_num(n.pad[3]), fmt_num(n.pad[0]), fmt_num(n.pad[1]), fmt_num(n.pad[2])
                ));
                out.push_str(&format!("{pad}{container}({}) {{ // {} {}\n", &e[2..], n.name, n.id));
                for c in &n.children {
                    self.compose(c, n.bbox, indent + 1, out);
                }
                out.push_str(&format!("{pad}}}\n"));
                return;
            }
            e
        } else {
            String::new()
        };
        if n.children.is_empty() {
            out.push_str(&format!("{pad}{container}(modifier = {modifier}) // {} {}\n", n.name, n.id));
        } else {
            out.push_str(&format!("{pad}{container}(modifier = {modifier}{extra}) {{ // {} {}\n", n.name, n.id));
            for c in &n.children {
                self.compose(c, n.bbox, indent + 1, out);
            }
            out.push_str(&format!("{pad}}}\n"));
        }
    }

    fn android(&mut self, id: &str, parent_bbox: [f64; 4], indent: usize, out: &mut String, colors: &mut Vec<(String, String)>) {
        let n = self.nodes[self.by_id[id]].clone();
        let pad = "    ".repeat(indent);
        for note in self.downgrade_note(&n) {
            out.push_str(&format!("{pad}<!-- downgrade: {} -->\n", esc(&note)));
        }
        if !n.visible {
            out.push_str(&format!("{pad}<!-- invisible {} ({}) -->\n", esc(&n.name), n.id));
            return;
        }
        let (w, h) = (n.bbox[2], n.bbox[3]);
        let (ox, oy) = (n.bbox[0] - parent_bbox[0], n.bbox[1] - parent_bbox[1]);
        let bg = n.fill.as_ref().and_then(paint_rgba).map(|c| {
            let name = format!("fig_{}", snake_case(&n.name));
            let val = color_android_xml(c);
            if !colors.iter().any(|(k, _)| *k == name) {
                colors.push((name.clone(), val));
            }
            format!("\n{pad}    android:background=\"@color/{name}\"")
        }).unwrap_or_default();
        let margin = if ox != 0.0 || oy != 0.0 {
            format!("\n{pad}    android:layout_marginStart=\"{}dp\" android:layout_marginTop=\"{}dp\"", fmt_num(ox), fmt_num(oy))
        } else { String::new() };
        if n.ty == "TEXT" {
            let tc = n.fill.as_ref().and_then(paint_rgba)
                .map(|c| format!("\n{pad}    android:textColor=\"{}\"", color_android_xml(c)))
                .unwrap_or_default();
            let ts = n.font_size.map(|s| format!("\n{pad}    android:textSize=\"{}sp\"", fmt_num(s))).unwrap_or_default();
            out.push_str(&format!(
                "{pad}<TextView android:id=\"@+id/{}\" android:layout_width=\"{}dp\" android:layout_height=\"{}dp\"{margin}{tc}{ts}\n{pad}    android:text=\"{}\" />\n",
                snake_case(&n.name), fmt_num(w), fmt_num(h), esc(n.text.as_deref().unwrap_or(&n.name))
            ));
            return;
        }
        let (tag, orient) = match n.stack_mode.as_deref() {
            Some("HORIZONTAL") => ("LinearLayout", " android:orientation=\"horizontal\""),
            Some("VERTICAL") => ("LinearLayout", " android:orientation=\"vertical\""),
            _ => ("FrameLayout", ""),
        };
        let padding = if n.pad.iter().any(|p| *p != 0.0) {
            format!("\n{pad}    android:paddingStart=\"{}dp\" android:paddingTop=\"{}dp\" android:paddingEnd=\"{}dp\" android:paddingBottom=\"{}dp\"",
                fmt_num(n.pad[3]), fmt_num(n.pad[0]), fmt_num(n.pad[1]), fmt_num(n.pad[2]))
        } else { String::new() };
        if n.children.is_empty() {
            out.push_str(&format!(
                "{pad}<{tag} android:id=\"@+id/{}\" android:layout_width=\"{}dp\" android:layout_height=\"{}dp\"{orient}{margin}{bg}{padding} />\n",
                snake_case(&n.name), fmt_num(w), fmt_num(h)
            ));
        } else {
            out.push_str(&format!(
                "{pad}<{tag} android:id=\"@+id/{}\" android:layout_width=\"{}dp\" android:layout_height=\"{}dp\"{orient}{margin}{bg}{padding}>\n",
                snake_case(&n.name), fmt_num(w), fmt_num(h)
            ));
            for c in &n.children {
                self.android(c, n.bbox, indent + 1, out, colors);
            }
            out.push_str(&format!("{pad}</{tag}>\n"));
        }
    }

    fn web(&mut self, id: &str, parent_bbox: [f64; 4], indent: usize, out: &mut String) {
        let n = self.nodes[self.by_id[id]].clone();
        let pad = "  ".repeat(indent);
        for note in self.downgrade_note(&n) {
            out.push_str(&format!("{pad}<!-- downgrade: {} -->\n", esc(&note)));
        }
        if !n.visible {
            out.push_str(&format!("{pad}<!-- invisible {} ({}) -->\n", esc(&n.name), n.id));
            return;
        }
        let rem = |v: f64| fmt_num(v / 16.0);
        let (w, h) = (n.bbox[2], n.bbox[3]);
        let (ox, oy) = (n.bbox[0] - parent_bbox[0], n.bbox[1] - parent_bbox[1]);
        let mut style = format!("width:{}rem;height:{}rem;", rem(w), rem(h));
        if ox != 0.0 || oy != 0.0 {
            style.push_str(&format!("position:absolute;left:{}rem;top:{}rem;", rem(ox), rem(oy)));
        } else {
            style.push_str("position:relative;");
        }
        if let Some(c) = n.fill.as_ref().and_then(paint_rgba) {
            if n.ty != "TEXT" {
                style.push_str(&format!("background:{};", color_css(c)));
            }
        }
        if let Some(r) = n.corner_radius {
            if r > 0.0 {
                style.push_str(&format!("border-radius:{}rem;", rem(r)));
            }
        }
        if n.opacity != 1.0 {
            style.push_str(&format!("opacity:{};", fmt_num(n.opacity)));
        }
        match n.stack_mode.as_deref() {
            Some("HORIZONTAL") => style.push_str("display:flex;flex-direction:row;"),
            Some("VERTICAL") => style.push_str("display:flex;flex-direction:column;"),
            _ => {}
        }
        if n.stack_spacing != 0.0 {
            style.push_str(&format!("gap:{}rem;", rem(n.stack_spacing)));
        }
        if n.pad.iter().any(|p| *p != 0.0) {
            style.push_str(&format!("padding:{}rem {}rem {}rem {}rem;", rem(n.pad[0]), rem(n.pad[1]), rem(n.pad[2]), rem(n.pad[3])));
        }
        if n.ty == "TEXT" {
            if let Some(c) = n.fill.as_ref().and_then(paint_rgba) {
                style.push_str(&format!("color:{};", color_css(c)));
            }
            if let Some(s) = n.font_size {
                style.push_str(&format!("font-size:{}rem;", rem(s)));
            }
            if let Some(f) = &n.font_family {
                style.push_str(&format!("font-family:'{}',sans-serif;", esc(f)));
            }
            out.push_str(&format!(
                "{pad}<div class=\"{}\" style=\"{style}\">{}</div>\n",
                snake_case(&n.name), esc(n.text.as_deref().unwrap_or(&n.name))
            ));
            return;
        }
        if n.children.is_empty() {
            out.push_str(&format!("{pad}<div class=\"{}\" style=\"{style}\"></div>\n", snake_case(&n.name)));
        } else {
            out.push_str(&format!("{pad}<div class=\"{}\" style=\"{style}\">\n", snake_case(&n.name)));
            for c in &n.children {
                self.web(c, n.bbox, indent + 1, out);
            }
            out.push_str(&format!("{pad}</div>\n"));
        }
    }
}

// ---------- main entry ----------
pub fn codegen(bundle: &Path, out_dir: &Path, opts: &CodegenOptions) -> Result<CodegenReport> {
    let (nodes, by_id, blobs) = load_bundle(bundle)?;
    let mut report = CodegenReport::default();
    let want = |p: &str| opts.platforms.is_empty() || opts.platforms.iter().any(|x| x == p);

    // top-level frames: parent is a CANVAS, type FRAME/SYMBOL
    let frames: Vec<&Node> = nodes
        .iter()
        .filter(|n| {
            n.depth == 2
                && (n.ty == "FRAME" || n.ty == "SYMBOL")
                && opts.frame.as_ref().is_none_or(|f| f == &n.id || f == &n.name)
        })
        .collect();
    report.frames = frames.len();

    let mut used_names: HashSet<String> = HashSet::new();
    let mut colors: Vec<(String, String)> = Vec::new();
    for frame in &frames {
        let mut base = snake_case(&frame.name);
        if !used_names.insert(base.clone()) {
            base = format!("{base}_{}", frame.id.replace(':', "_"));
            used_names.insert(base.clone());
        }
        let mut ctx = Ctx { nodes: &nodes, by_id: &by_id, downgrades: 0 };
        if want("compose") {
            let dir = out_dir.join("compose");
            std::fs::create_dir_all(&dir)?;
            let mut body = String::new();
            ctx.compose(&frame.id, frame.bbox, 1, &mut body);
            let code = format!(
                "// Generated by fig2json codegen from frame {} ({})\npackage fig2json.generated\n\nimport androidx.compose.foundation.background\nimport androidx.compose.foundation.layout.*\nimport androidx.compose.foundation.shape.RoundedCornerShape\nimport androidx.compose.material3.Text\nimport androidx.compose.runtime.Composable\nimport androidx.compose.ui.Modifier\nimport androidx.compose.ui.draw.alpha\nimport androidx.compose.ui.graphics.Color\nimport androidx.compose.ui.unit.dp\nimport androidx.compose.ui.unit.sp\n\n@Composable\nfun {}() {{\n{body}}}\n",
                frame.name, frame.id, pascal_case(&frame.name)
            );
            let path = dir.join(format!("{}.kt", pascal_case(&frame.name)));
            std::fs::write(&path, code)?;
            report.files.push(path);
        }
        if want("android-xml") {
            let dir = out_dir.join("android-xml/layout");
            std::fs::create_dir_all(&dir)?;
            let mut body = String::new();
            ctx.android(&frame.id, frame.bbox, 1, &mut body, &mut colors);
            let code = format!(
                "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<!-- Generated by fig2json codegen from frame {} ({}) -->\n<FrameLayout xmlns:android=\"http://schemas.android.com/apk/res/android\"\n    android:layout_width=\"match_parent\" android:layout_height=\"match_parent\">\n{body}</FrameLayout>\n",
                esc(&frame.name), frame.id
            );
            let path = dir.join(format!("{base}.xml"));
            std::fs::write(&path, code)?;
            report.files.push(path);
        }
        if want("web") {
            let dir = out_dir.join("web");
            std::fs::create_dir_all(&dir)?;
            let mut body = String::new();
            ctx.web(&frame.id, frame.bbox, 1, &mut body);
            let code = format!(
                "<!-- Generated by fig2json codegen from frame {} ({}) -->\n<div class=\"{base}\" style=\"position:relative;width:{}rem;height:{}rem;\">\n{body}</div>\n",
                esc(&frame.name), frame.id, fmt_num(frame.bbox[2] / 16.0), fmt_num(frame.bbox[3] / 16.0)
            );
            let path = dir.join(format!("{base}.html"));
            std::fs::write(&path, code)?;
            report.files.push(path);
        }
        report.downgrades += ctx.downgrades;
    }
    if want("android-xml") && !colors.is_empty() {
        let dir = out_dir.join("android-xml/values");
        std::fs::create_dir_all(&dir)?;
        let mut xml = String::from("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<resources>\n");
        for (name, val) in &colors {
            xml.push_str(&format!("    <color name=\"{name}\">{val}</color>\n"));
        }
        xml.push_str("</resources>\n");
        let path = dir.join("colors.xml");
        std::fs::write(&path, xml)?;
        report.files.push(path);
    }

    // vectors (dedupe by path+size+paint)
    let vec_dir = out_dir.join("assets/vectors");
    std::fs::create_dir_all(&vec_dir)?;
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut mapping = serde_json::Map::new();
    for n in nodes.iter().filter(|n| n.ty == "VECTOR") {
        report.vectors_total += 1;
        let Some(path) = node_path(n, &blobs) else { continue };
        report.vectors_decoded += 1;
        let fill = n.fill.as_ref().and_then(paint_rgba);
        let stroke = n.stroke.as_ref().and_then(paint_rgba);
        let key = format!("{path}|{}x{}|{fill:?}|{stroke:?}|{}", fmt_num(n.normalized[0]), fmt_num(n.normalized[1]), fmt_num(n.stroke_weight));
        let file_base = if let Some(existing) = seen.get(&key) {
            existing.clone()
        } else {
            let mut base = snake_case(&n.name);
            if seen.values().any(|v| v == &base) {
                base = format!("{base}_{}", seen.len());
            }
            let (w, h) = (n.normalized[0].max(1.0), n.normalized[1].max(1.0));
            let fill_css = fill.map(color_css).unwrap_or_else(|| "none".into());
            let stroke_css = stroke.map(|c| format!(" stroke=\"{}\" stroke-width=\"{}\" fill=\"none\"", color_css(c), fmt_num(n.stroke_weight))).unwrap_or_default();
            let svg = format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {} {}\" width=\"{}\" height=\"{}\"><path d=\"{path}\" fill=\"{fill_css}\"{stroke_css}/></svg>\n",
                fmt_num(w), fmt_num(h), fmt_num(w), fmt_num(h)
            );
            std::fs::write(vec_dir.join(format!("{base}.svg")), svg)?;
            let vd_fill = fill.map(|c| format!(" android:fillColor=\"{}\"", color_android_xml(c))).unwrap_or_default();
            let vd_stroke = stroke.map(|c| format!(" android:strokeColor=\"{}\" android:strokeWidth=\"{}\"", color_android_xml(c), fmt_num(n.stroke_weight))).unwrap_or_default();
            let vd = format!(
                "<vector xmlns:android=\"http://schemas.android.com/apk/res/android\" android:width=\"{}dp\" android:height=\"{}dp\" android:viewportWidth=\"{}\" android:viewportHeight=\"{}\">\n    <path android:pathData=\"{path}\"{vd_fill}{vd_stroke} />\n</vector>\n",
                fmt_num(w), fmt_num(h), fmt_num(w), fmt_num(h)
            );
            std::fs::write(vec_dir.join(format!("{base}.xml")), vd)?;
            let iv_fill = fill.map(|c| format!("fill = SolidColor(Color({}))", color_compose(c))).unwrap_or_else(|| "fill = null".into());
            let iv = format!(
                "// Generated by fig2json codegen (vector {})\npackage fig2json.generated.vectors\n\nimport androidx.compose.ui.graphics.Color\nimport androidx.compose.ui.graphics.SolidColor\nimport androidx.compose.ui.graphics.vector.ImageVector\nimport androidx.compose.ui.graphics.vector.path\nimport androidx.compose.ui.unit.dp\n\nval {}: ImageVector\n    get() = ImageVector.Builder(name = \"{base}\", defaultWidth = {}.dp, defaultHeight = {}.dp, viewportWidth = {}f, viewportHeight = {}f).apply {{\n        path({iv_fill}) {{\n{}        }}\n    }}.build()\n",
                n.id, pascal_case(&base), fmt_num(w), fmt_num(h), fmt_num(w), fmt_num(h),
                path_to_compose_dsl(&path)
            );
            std::fs::write(vec_dir.join(format!("{}.kt", pascal_case(&base))), iv)?;
            seen.insert(key, base.clone());
            base
        };
        mapping.insert(n.id.clone(), json!({"name": n.name, "file": file_base}));
    }
    report.vectors_unique = seen.len();
    let map_path = vec_dir.join("vectors.json");
    std::fs::write(&map_path, serde_json::to_string_pretty(&Value::Object(mapping))?)?;
    report.files.push(map_path);

    // images: copy + rename table
    let img_dir = out_dir.join("assets/images");
    std::fs::create_dir_all(&img_dir)?;
    let mut img_map = serde_json::Map::new();
    let mut copied: HashMap<String, String> = HashMap::new();
    for n in &nodes {
        let Some(hash) = &n.image_hash else { continue };
        if copied.contains_key(hash) {
            continue;
        }
        // find asset file by hash prefix
        let assets = bundle.join("assets");
        let found = std::fs::read_dir(&assets).ok().and_then(|rd| {
            rd.filter_map(|e| e.ok())
                .find(|e| e.file_name().to_string_lossy().starts_with(hash.as_str()))
                .map(|e| e.path())
        });
        if let Some(src) = found {
            let ext = src.extension().and_then(|e| e.to_str()).unwrap_or("bin").to_string();
            let mut name = snake_case(&n.name);
            if copied.values().any(|v| v == &format!("{name}.{ext}")) {
                name = format!("{name}_{}", &hash[..8]);
            }
            let dest_name = format!("{name}.{ext}");
            std::fs::copy(&src, img_dir.join(&dest_name))?;
            copied.insert(hash.clone(), dest_name.clone());
            img_map.insert(hash.clone(), json!({"file": dest_name, "nodeId": n.id, "nodeName": n.name}));
            report.images_copied += 1;
        }
    }
    let img_map_path = img_dir.join("images.json");
    std::fs::write(&img_map_path, serde_json::to_string_pretty(&Value::Object(img_map))?)?;
    report.files.push(img_map_path);

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn naming() {
        assert_eq!(snake_case("Home Screen/BigBtn"), "home_screen_big_btn");
        assert_eq!(snake_case("123"), "fig_123");
        assert_eq!(pascal_case("home screen"), "HomeScreen");
    }

    #[test]
    fn commands_path() {
        let cmds = json!(["M", 0, 0, "L", 10, 0, "C", 1, 2, 3, 4, 10, 10, "Z"]);
        assert_eq!(commands_to_path(&cmds).unwrap(), "M 0 0L 10 0C 1 2 3 4 10 10Z");
    }

    #[test]
    fn network_path_triangle() {
        let net = json!({
            "vertices": [{"x":0,"y":0},{"x":10,"y":0},{"x":10,"y":10}],
            "segments": [
                {"start":{"vertex":0,"dx":0,"dy":0},"end":{"vertex":1,"dx":0,"dy":0}},
                {"start":{"vertex":1,"dx":0,"dy":0},"end":{"vertex":2,"dx":0,"dy":0}},
                {"start":{"vertex":2,"dx":0,"dy":0},"end":{"vertex":0,"dx":0,"dy":0}}
            ],
            "regions": [{"windingRule":"NONZERO","loops":[{"segments":[0,1,2]}]}]
        });
        assert_eq!(network_to_path(&net).unwrap(), "M 0 0L 10 0L 10 10L 0 0Z");
    }

    #[test]
    fn color_orders() {
        let c = Rgba { r: 1.0, g: 0.0, b: 0.0, a: 0.5 };
        assert_eq!(color_css(c), "#FF000080");
        assert_eq!(color_android_xml(c), "#80FF0000");
        assert_eq!(color_compose(c), "0x80FF0000");
    }
}
