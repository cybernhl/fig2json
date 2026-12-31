//! Stage 3: platform emitter JSON.
//!
//! From a stage-1/2 index bundle (`nodes.jsonl` + `index.jsonl` +
//! `candidates.jsonl`) emit one trimmed JSON per platform under
//! `<out>/platforms/`: web / android-xml / compose / ios / cmp-kmp /
//! desktop. These small files are what the MCP half mounts and queries;
//! the MCP server itself is not built in this repo — this module only
//! defines the emitter JSON shape it consumes (see `docs/EMIT.md`).
//!
//! Rules carried over from stages 1-2: nothing is silently dropped.
//! Exclusion candidates (dummy / duplicate / invisible / internal-canvas)
//! stay in the output, marked with `candidate: [...]`, unless
//! `--exclude-candidates` is passed explicitly, in which case candidate
//! subtrees are removed and counted in the file header.
//!
//! Colors are stored as float RGBA in the IR and converted only at emit
//! time, in each platform's own order:
//! - web / desktop: CSS `#RRGGBBAA` (alpha last)
//! - android-xml:   `#AARRGGBB` (alpha first)
//! - compose / cmp-kmp: `0xAARRGGBB` (alpha first)
//! - ios:           `{r, g, b, a}` float components
//!
//! Paint opacity stays a separate field; it is not baked into alpha.
//!
//! Lengths: fig px * `scale`, then divided by `rem_base` for web (rem).
//! Units: web=rem, android-xml/compose/cmp-kmp=dp (text sp), ios=pt,
//! desktop=px.

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Web,
    AndroidXml,
    Compose,
    Ios,
    CmpKmp,
    Desktop,
}

impl Platform {
    pub fn all() -> [Platform; 6] {
        [
            Platform::Web,
            Platform::AndroidXml,
            Platform::Compose,
            Platform::Ios,
            Platform::CmpKmp,
            Platform::Desktop,
        ]
    }
    pub fn name(&self) -> &'static str {
        match self {
            Platform::Web => "web",
            Platform::AndroidXml => "android-xml",
            Platform::Compose => "compose",
            Platform::Ios => "ios",
            Platform::CmpKmp => "cmp-kmp",
            Platform::Desktop => "desktop",
        }
    }
    pub fn parse(s: &str) -> Result<Platform> {
        Platform::all()
            .into_iter()
            .find(|p| p.name() == s.trim())
            .ok_or_else(|| anyhow!("unknown platform {:?} (web, android-xml, compose, ios, cmp-kmp, desktop)", s))
    }
    fn unit(&self) -> &'static str {
        match self {
            Platform::Web => "rem",
            Platform::AndroidXml | Platform::Compose | Platform::CmpKmp => "dp",
            Platform::Ios => "pt",
            Platform::Desktop => "px",
        }
    }
    fn text_unit(&self) -> &'static str {
        match self {
            Platform::AndroidXml | Platform::Compose | Platform::CmpKmp => "sp",
            _ => self.unit(),
        }
    }
    fn color_format(&self) -> &'static str {
        match self {
            Platform::Web | Platform::Desktop => "#RRGGBBAA",
            Platform::AndroidXml => "#AARRGGBB",
            Platform::Compose | Platform::CmpKmp => "0xAARRGGBB",
            Platform::Ios => "rgba-float",
        }
    }
}

#[derive(Clone, Debug)]
pub struct EmitOptions {
    pub platforms: Vec<Platform>,
    /// fig px -> platform unit multiplier (before rem division).
    pub scale: f64,
    /// px per rem for the web platform.
    pub rem_base: f64,
    pub exclude_candidates: bool,
}

impl Default for EmitOptions {
    fn default() -> Self {
        EmitOptions {
            platforms: Platform::all().to_vec(),
            scale: 1.0,
            rem_base: 16.0,
            exclude_candidates: false,
        }
    }
}

#[derive(Debug, Default)]
pub struct EmitReport {
    pub nodes_in: usize,
    pub nodes_out: usize,
    pub excluded: usize,
    pub tokens: usize,
    /// (platform name, file path, bytes)
    pub files: Vec<(String, PathBuf, u64)>,
}

// ---------- IR (float RGBA, fig px) ----------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f64,
    pub g: f64,
    pub b: f64,
    pub a: f64,
}

fn byte(v: f64) -> u32 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u32
}

/// CSS order, alpha last: `#RRGGBBAA`.
pub fn color_css(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}{:02X}", byte(c.r), byte(c.g), byte(c.b), byte(c.a))
}
/// Android XML order, alpha first: `#AARRGGBB`.
pub fn color_android_xml(c: Rgba) -> String {
    format!("#{:02X}{:02X}{:02X}{:02X}", byte(c.a), byte(c.r), byte(c.g), byte(c.b))
}
/// Compose / CMP order, alpha first: `0xAARRGGBB`.
pub fn color_compose(c: Rgba) -> String {
    format!("0x{:02X}{:02X}{:02X}{:02X}", byte(c.a), byte(c.r), byte(c.g), byte(c.b))
}

fn round(v: f64, places: u32) -> f64 {
    let m = 10f64.powi(places as i32);
    (v * m).round() / m
}

/// JSON number, integral values without a trailing `.0`.
fn num(v: f64, places: u32) -> Value {
    let r = round(v, places);
    if r == r.trunc() && r.abs() < 9e15 {
        json!(r as i64)
    } else {
        json!(r)
    }
}

struct Ctx<'a> {
    platform: Platform,
    opts: &'a EmitOptions,
}

impl Ctx<'_> {
    /// fig px -> platform length value.
    fn len(&self, px: f64) -> Value {
        let v = px * self.opts.scale;
        match self.platform {
            Platform::Web => num(v / self.opts.rem_base, 4),
            _ => num(v, 2),
        }
    }
    fn color(&self, c: Rgba) -> Value {
        match self.platform {
            Platform::Web | Platform::Desktop => json!(color_css(c)),
            Platform::AndroidXml => json!(color_android_xml(c)),
            Platform::Compose | Platform::CmpKmp => json!(color_compose(c)),
            Platform::Ios => json!({
                "r": num(c.r, 4), "g": num(c.g, 4), "b": num(c.b, 4), "a": num(c.a, 4)
            }),
        }
    }
}

#[derive(Default)]
struct Paint {
    kind: String,
    color: Option<Rgba>,
    stops: Vec<(f64, Rgba)>,
    image_hash: Option<String>,
    scale_mode: Option<String>,
    opacity: f64,
    visible: bool,
    blend: Option<String>,
}

#[derive(Default)]
struct Layout {
    direction: String,
    gap: Option<f64>,
    counter_gap: Option<f64>,
    padding: [f64; 4], // top right bottom left
    justify: Option<String>,
    align: Option<String>,
    wrap: bool,
}

#[derive(Default)]
struct Text {
    characters: String,
    family: Option<String>,
    style: Option<String>,
    size: f64,
    line_height: Option<(String, f64)>, // units, value
    letter_spacing: Option<(String, f64)>,
    align: Option<String>,
}

#[derive(Default)]
struct Ir {
    id: String,
    parent: Option<String>,
    position: String,
    name: String,
    node_type: String,
    canvas: String,
    visible: bool,
    opacity: f64,
    bbox: [f64; 4], // x y w h absolute, fig px
    size: [f64; 2],
    children: Vec<String>,
    candidate: Vec<String>,
    fills: Vec<Paint>,
    strokes: Vec<Paint>,
    stroke_weight: f64,
    stroke_align: Option<String>,
    corner_radius: Option<f64>,
    corner_radii: Option<[f64; 4]>, // TL TR BR BL
    effects: Vec<Value>,            // pre-trimmed, colors still float RGBA objects
    layout: Option<Layout>,
    text: Option<Text>,
    symbol_id: Option<String>,
    constraints: Option<(String, String)>,
    clips: bool,
}

enum TokenVal {
    Color(Rgba),
    Float(f64),
    Text(String),
    Bool(bool),
    Alias(String),
}

struct Token {
    id: String,
    name: String,
    resolved_type: String,
    values: Vec<(String, TokenVal)>, // mode id, value
}

// ---------- bundle reading ----------

fn s(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}
fn f(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}
fn rgba(v: Option<&Value>) -> Option<Rgba> {
    let v = v?;
    Some(Rgba {
        r: f(v.get("r")),
        g: f(v.get("g")),
        b: f(v.get("b")),
        a: v.get("a").and_then(Value::as_f64).unwrap_or(1.0),
    })
}
fn guid(v: Option<&Value>) -> Option<String> {
    let v = v?;
    Some(format!("{}:{}", v.get("sessionID")?.as_i64()?, v.get("localID")?.as_i64()?))
}

fn parse_paint(p: &Value) -> Paint {
    let mut paint = Paint {
        kind: s(p.get("type")).unwrap_or("").to_string(),
        color: rgba(p.get("color")),
        opacity: p.get("opacity").and_then(Value::as_f64).unwrap_or(1.0),
        visible: p.get("visible").and_then(Value::as_bool).unwrap_or(true),
        blend: s(p.get("blendMode")).filter(|b| *b != "NORMAL").map(str::to_string),
        scale_mode: s(p.get("imageScaleMode")).map(str::to_string),
        ..Default::default()
    };
    if let Some(stops) = p.get("stops").and_then(Value::as_array) {
        for st in stops {
            if let Some(c) = rgba(st.get("color")) {
                paint.stops.push((f(st.get("position")), c));
            }
        }
    }
    if let Some(hash) = p.get("image").and_then(|i| i.get("hash")).and_then(Value::as_array) {
        paint.image_hash = Some(
            hash.iter()
                .map(|b| format!("{:02x}", b.as_u64().unwrap_or(0) as u8))
                .collect(),
        );
    }
    paint
}

fn parse_paints(v: Option<&Value>) -> Vec<Paint> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().map(parse_paint).collect())
        .unwrap_or_default()
}

fn read_lines(path: &Path) -> Result<Vec<Value>> {
    let file = std::fs::File::open(path)
        .with_context(|| format!("open {} (is this an index bundle dir?)", path.display()))?;
    let mut out = Vec::new();
    for line in BufReader::with_capacity(1 << 20, file).lines() {
        let line = line?;
        if !line.trim().is_empty() {
            out.push(serde_json::from_str(&line)?);
        }
    }
    Ok(out)
}

struct Bundle {
    nodes: Vec<Ir>, // DFS document order
    tokens: Vec<Token>,
}

fn load_bundle(bundle_dir: &Path) -> Result<Bundle> {
    let index = read_lines(&bundle_dir.join("index.jsonl"))?;
    let mut by_id: HashMap<String, Ir> = HashMap::with_capacity(index.len());
    let mut order: Vec<String> = Vec::with_capacity(index.len());
    for e in &index {
        let id = s(e.get("id")).unwrap_or_default().to_string();
        let bb = e.get("absoluteBoundingBox");
        let sz = e.get("size");
        order.push(id.clone());
        by_id.insert(
            id.clone(),
            Ir {
                id,
                parent: s(e.get("parentId")).map(str::to_string),
                position: s(e.get("position")).unwrap_or_default().to_string(),
                name: s(e.get("name")).unwrap_or_default().to_string(),
                node_type: s(e.get("type")).unwrap_or_default().to_string(),
                canvas: s(e.get("canvas")).unwrap_or_default().to_string(),
                visible: e.get("visible").and_then(Value::as_bool).unwrap_or(true),
                opacity: 1.0,
                bbox: [
                    f(bb.and_then(|b| b.get("x"))),
                    f(bb.and_then(|b| b.get("y"))),
                    f(bb.and_then(|b| b.get("width"))),
                    f(bb.and_then(|b| b.get("height"))),
                ],
                size: [f(sz.and_then(|b| b.get("x"))), f(sz.and_then(|b| b.get("y")))],
                ..Default::default()
            },
        );
    }

    // candidates.jsonl: marked, not deleted
    if let Ok(cands) = read_lines(&bundle_dir.join("candidates.jsonl")) {
        for c in &cands {
            if let (Some(id), Some(reasons)) = (s(c.get("id")), c.get("reasons").and_then(Value::as_array)) {
                if let Some(ir) = by_id.get_mut(id) {
                    ir.candidate = reasons.iter().filter_map(|r| r.as_str().map(str::to_string)).collect();
                }
            }
        }
    }

    // nodes.jsonl: stream raw nodes, keep only trimmed IR fields
    let mut tokens = Vec::new();
    let file = std::fs::File::open(bundle_dir.join("nodes.jsonl"))
        .with_context(|| format!("open {}", bundle_dir.join("nodes.jsonl").display()))?;
    for line in BufReader::with_capacity(1 << 20, file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let n: Value = serde_json::from_str(&line)?;
        let Some(id) = guid(n.get("guid")) else { continue };
        if s(n.get("type")) == Some("VARIABLE") {
            tokens.push(parse_token(&id, &n));
        }
        let Some(ir) = by_id.get_mut(&id) else { continue };
        ir.opacity = n.get("opacity").and_then(Value::as_f64).unwrap_or(1.0);
        ir.fills = parse_paints(n.get("fillPaints"));
        ir.strokes = parse_paints(n.get("strokePaints"));
        ir.stroke_weight = f(n.get("strokeWeight"));
        ir.stroke_align = s(n.get("strokeAlign")).map(str::to_string);
        ir.corner_radius = n.get("cornerRadius").and_then(Value::as_f64);
        let radii = [
            n.get("rectangleTopLeftCornerRadius").and_then(Value::as_f64),
            n.get("rectangleTopRightCornerRadius").and_then(Value::as_f64),
            n.get("rectangleBottomRightCornerRadius").and_then(Value::as_f64),
            n.get("rectangleBottomLeftCornerRadius").and_then(Value::as_f64),
        ];
        if radii.iter().all(Option::is_some) {
            ir.corner_radii = Some([radii[0].unwrap(), radii[1].unwrap(), radii[2].unwrap(), radii[3].unwrap()]);
        }
        ir.effects = parse_effects(n.get("effects"));
        ir.layout = parse_layout(&n);
        ir.text = parse_text(&n);
        ir.symbol_id = guid(n.get("symbolData").and_then(|d| d.get("symbolID")));
        if let (Some(h), Some(v)) = (s(n.get("horizontalConstraint")), s(n.get("verticalConstraint"))) {
            ir.constraints = Some((h.to_string(), v.to_string()));
        }
        ir.clips = n.get("clipsContent").and_then(Value::as_bool).unwrap_or(false);
    }

    // children, sorted by fractional position; then DFS document order
    let mut children: HashMap<String, Vec<String>> = HashMap::new();
    let mut roots: Vec<String> = Vec::new();
    for id in &order {
        match &by_id[id].parent {
            Some(p) if by_id.contains_key(p) => children.entry(p.clone()).or_default().push(id.clone()),
            _ => roots.push(id.clone()),
        }
    }
    for kids in children.values_mut() {
        kids.sort_by(|a, b| by_id[a].position.cmp(&by_id[b].position));
    }
    roots.sort_by(|a, b| by_id[a].position.cmp(&by_id[b].position));
    for (id, kids) in &children {
        if let Some(ir) = by_id.get_mut(id) {
            ir.children = kids.clone();
        }
    }
    let mut nodes = Vec::with_capacity(order.len());
    let mut stack: Vec<String> = roots.into_iter().rev().collect();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        let ir = by_id.remove(&id).unwrap();
        for kid in ir.children.iter().rev() {
            stack.push(kid.clone());
        }
        nodes.push(ir);
    }
    // orphans unreachable from roots (parent cycle / missing): keep, never drop
    for id in order {
        if let Some(ir) = by_id.remove(&id) {
            nodes.push(ir);
        }
    }
    Ok(Bundle { nodes, tokens })
}

fn parse_effects(v: Option<&Value>) -> Vec<Value> {
    let Some(arr) = v.and_then(Value::as_array) else { return Vec::new() };
    arr.iter()
        .map(|e| {
            let mut m = Map::new();
            m.insert("type".into(), json!(s(e.get("type")).unwrap_or("")));
            if let Some(c) = rgba(e.get("color")) {
                m.insert("color".into(), json!({"r": c.r, "g": c.g, "b": c.b, "a": c.a}));
            }
            if let Some(o) = e.get("offset") {
                m.insert("offset".into(), json!({"x": f(o.get("x")), "y": f(o.get("y"))}));
            }
            if let Some(r) = e.get("radius").and_then(Value::as_f64) {
                m.insert("radius".into(), json!(r));
            }
            if let Some(sp) = e.get("spread").and_then(Value::as_f64) {
                if sp != 0.0 {
                    m.insert("spread".into(), json!(sp));
                }
            }
            if e.get("visible").and_then(Value::as_bool) == Some(false) {
                m.insert("visible".into(), json!(false));
            }
            Value::Object(m)
        })
        .collect()
}

fn parse_layout(n: &Value) -> Option<Layout> {
    let mode = s(n.get("stackMode"))?;
    if mode != "HORIZONTAL" && mode != "VERTICAL" {
        return None;
    }
    let v_pad = f(n.get("stackVerticalPadding"));
    let h_pad = f(n.get("stackHorizontalPadding"));
    Some(Layout {
        direction: if mode == "HORIZONTAL" { "row".into() } else { "column".into() },
        gap: n.get("stackSpacing").and_then(Value::as_f64),
        counter_gap: n.get("stackCounterSpacing").and_then(Value::as_f64),
        padding: [
            v_pad,
            n.get("stackPaddingRight").and_then(Value::as_f64).unwrap_or(h_pad),
            n.get("stackPaddingBottom").and_then(Value::as_f64).unwrap_or(v_pad),
            h_pad,
        ],
        justify: s(n.get("stackPrimaryAlignItems")).map(str::to_string),
        align: s(n.get("stackCounterAlignItems")).map(str::to_string),
        wrap: s(n.get("stackWrap")) == Some("WRAP"),
    })
}

fn parse_text(n: &Value) -> Option<Text> {
    let chars = s(n.get("textData").and_then(|t| t.get("characters")))?;
    let font = n.get("fontName");
    let metric = |key: &str| -> Option<(String, f64)> {
        let m = n.get(key)?;
        Some((s(m.get("units")).unwrap_or("PIXELS").to_string(), f(m.get("value"))))
    };
    Some(Text {
        characters: chars.to_string(),
        family: font.and_then(|x| s(x.get("family"))).map(str::to_string),
        style: font.and_then(|x| s(x.get("style"))).map(str::to_string),
        size: f(n.get("fontSize")),
        line_height: metric("lineHeight"),
        letter_spacing: metric("letterSpacing"),
        align: s(n.get("textAlignHorizontal")).map(str::to_string),
    })
}

fn parse_token(id: &str, n: &Value) -> Token {
    let mut values = Vec::new();
    if let Some(entries) = n
        .get("variableDataValues")
        .and_then(|v| v.get("entries"))
        .and_then(Value::as_array)
    {
        for e in entries {
            let mode = guid(e.get("modeID")).unwrap_or_default();
            let data = e.get("variableData");
            let value = data.and_then(|d| d.get("value"));
            let alias = value
                .and_then(|v| v.get("alias"))
                .and_then(|a| guid(a.get("guid")));
            let val = rgba(value.and_then(|v| v.get("colorValue")))
                .map(TokenVal::Color)
                .or_else(|| {
                    value
                        .and_then(|v| v.get("floatValue"))
                        .and_then(Value::as_f64)
                        .map(TokenVal::Float)
                })
                .or_else(|| s(value.and_then(|v| v.get("stringValue"))).map(|x| TokenVal::Text(x.to_string())))
                .or_else(|| {
                    value
                        .and_then(|v| v.get("boolValue"))
                        .and_then(Value::as_bool)
                        .map(TokenVal::Bool)
                })
                .or_else(|| alias.map(TokenVal::Alias));
            if let Some(val) = val {
                values.push((mode, val));
            }
        }
    }
    Token {
        id: id.to_string(),
        name: s(n.get("name")).unwrap_or_default().to_string(),
        resolved_type: s(n.get("variableResolvedType")).unwrap_or_default().to_string(),
        values,
    }
}

// ---------- per-platform rendering ----------

fn paint_json(ctx: &Ctx, p: &Paint) -> Value {
    let mut m = Map::new();
    m.insert("type".into(), json!(p.kind.to_lowercase()));
    if let Some(c) = p.color {
        m.insert("color".into(), ctx.color(c));
    }
    if !p.stops.is_empty() {
        m.insert(
            "stops".into(),
            Value::Array(
                p.stops
                    .iter()
                    .map(|(pos, c)| json!({"position": num(*pos, 4), "color": ctx.color(*c)}))
                    .collect(),
            ),
        );
    }
    if let Some(h) = &p.image_hash {
        m.insert("imageHash".into(), json!(h));
    }
    if let Some(sm) = &p.scale_mode {
        m.insert("scaleMode".into(), json!(sm));
    }
    if p.opacity != 1.0 {
        m.insert("opacity".into(), num(p.opacity, 3));
    }
    if !p.visible {
        m.insert("visible".into(), json!(false));
    }
    if let Some(b) = &p.blend {
        m.insert("blendMode".into(), json!(b));
    }
    Value::Object(m)
}

fn metric_json(ctx: &Ctx, m: &Option<(String, f64)>) -> Option<Value> {
    let (units, value) = m.as_ref()?;
    Some(match units.as_str() {
        "PERCENT" => json!({"percent": num(*value, 2)}),
        // RAW line height is a unitless multiplier of the font size.
        "RAW" => json!({"ratio": num(*value, 4)}),
        _ => ctx.len(*value),
    })
}

fn node_json(ctx: &Ctx, ir: &Ir, kept_children: &[String]) -> Value {
    let mut m = Map::new();
    m.insert("id".into(), json!(ir.id));
    if let Some(p) = &ir.parent {
        m.insert("parentId".into(), json!(p));
    }
    m.insert("name".into(), json!(ir.name));
    m.insert("type".into(), json!(ir.node_type));
    if ir.node_type == "CANVAS" && !ir.canvas.is_empty() {
        m.insert("canvas".into(), json!(ir.canvas));
    }
    if !ir.visible {
        m.insert("visible".into(), json!(false));
    }
    if ir.opacity != 1.0 {
        m.insert("opacity".into(), num(ir.opacity, 3));
    }
    if !ir.candidate.is_empty() {
        m.insert("candidate".into(), json!(ir.candidate));
    }
    // bbox: [x, y, width, height] absolute; size only when it differs
    // from the bbox (rotation / scaling), otherwise bbox carries it.
    m.insert(
        "bbox".into(),
        json!([ctx.len(ir.bbox[0]), ctx.len(ir.bbox[1]), ctx.len(ir.bbox[2]), ctx.len(ir.bbox[3])]),
    );
    if (ir.size[0] - ir.bbox[2]).abs() > 0.01 || (ir.size[1] - ir.bbox[3]).abs() > 0.01 {
        m.insert("size".into(), json!([ctx.len(ir.size[0]), ctx.len(ir.size[1])]));
    }
    if !kept_children.is_empty() {
        m.insert("children".into(), json!(kept_children));
    }
    if !ir.fills.is_empty() {
        m.insert("fills".into(), Value::Array(ir.fills.iter().map(|p| paint_json(ctx, p)).collect()));
    }
    if !ir.strokes.is_empty() {
        m.insert("strokes".into(), Value::Array(ir.strokes.iter().map(|p| paint_json(ctx, p)).collect()));
        if ir.stroke_weight != 0.0 {
            m.insert("strokeWeight".into(), ctx.len(ir.stroke_weight));
        }
        if let Some(a) = &ir.stroke_align {
            m.insert("strokeAlign".into(), json!(a));
        }
    }
    if let Some(r) = ir.corner_radii {
        if r.iter().all(|x| *x == r[0]) {
            if r[0] != 0.0 {
                m.insert("cornerRadius".into(), ctx.len(r[0]));
            }
        } else if r.iter().any(|x| *x != 0.0) {
            m.insert(
                "cornerRadii".into(),
                json!({"topLeft": ctx.len(r[0]), "topRight": ctx.len(r[1]),
                       "bottomRight": ctx.len(r[2]), "bottomLeft": ctx.len(r[3])}),
            );
        }
    } else if let Some(r) = ir.corner_radius {
        if r != 0.0 {
            m.insert("cornerRadius".into(), ctx.len(r));
        }
    }
    if !ir.effects.is_empty() {
        let effects: Vec<Value> = ir
            .effects
            .iter()
            .map(|e| {
                let mut e = e.clone();
                if let Some(c) = rgba(e.get("color")) {
                    e["color"] = ctx.color(c);
                }
                if let Some(o) = e.get("offset").cloned() {
                    e["offset"] = json!({"x": ctx.len(f(o.get("x"))), "y": ctx.len(f(o.get("y")))});
                }
                for key in ["radius", "spread"] {
                    if let Some(v) = e.get(key).and_then(Value::as_f64) {
                        e[key] = ctx.len(v);
                    }
                }
                e
            })
            .collect();
        m.insert("effects".into(), Value::Array(effects));
    }
    if let Some(l) = &ir.layout {
        let mut lm = Map::new();
        lm.insert("direction".into(), json!(l.direction));
        if let Some(g) = l.gap {
            lm.insert("gap".into(), ctx.len(g));
        }
        if let Some(g) = l.counter_gap {
            lm.insert("counterGap".into(), ctx.len(g));
        }
        if l.padding.iter().all(|x| *x == l.padding[0]) {
            if l.padding[0] != 0.0 {
                lm.insert("padding".into(), ctx.len(l.padding[0]));
            }
        } else {
            lm.insert(
                "padding".into(),
                json!({"top": ctx.len(l.padding[0]), "right": ctx.len(l.padding[1]),
                       "bottom": ctx.len(l.padding[2]), "left": ctx.len(l.padding[3])}),
            );
        }
        if let Some(j) = &l.justify {
            lm.insert("justify".into(), json!(j));
        }
        if let Some(a) = &l.align {
            lm.insert("align".into(), json!(a));
        }
        if l.wrap {
            lm.insert("wrap".into(), json!(true));
        }
        m.insert("layout".into(), Value::Object(lm));
    }
    if let Some(t) = &ir.text {
        let mut tm = Map::new();
        tm.insert("characters".into(), json!(t.characters));
        if let Some(fam) = &t.family {
            tm.insert("fontFamily".into(), json!(fam));
        }
        if let Some(st) = &t.style {
            tm.insert("fontStyle".into(), json!(st));
        }
        if t.size != 0.0 {
            tm.insert("fontSize".into(), ctx.len(t.size));
        }
        if let Some(lh) = metric_json(ctx, &t.line_height) {
            tm.insert("lineHeight".into(), lh);
        }
        if let Some(ls) = metric_json(ctx, &t.letter_spacing) {
            tm.insert("letterSpacing".into(), ls);
        }
        if let Some(a) = &t.align {
            tm.insert("align".into(), json!(a));
        }
        m.insert("text".into(), Value::Object(tm));
    }
    if let Some(sid) = &ir.symbol_id {
        m.insert("symbolId".into(), json!(sid));
    }
    if let Some((h, v)) = &ir.constraints {
        m.insert("constraints".into(), json!([h, v])); // [horizontal, vertical]
    }
    if ir.clips {
        m.insert("clipsContent".into(), json!(true));
    }
    Value::Object(m)
}

fn token_json(ctx: &Ctx, t: &Token) -> Value {
    let values: Vec<Value> = t
        .values
        .iter()
        .map(|(mode, v)| {
            let value = match v {
                TokenVal::Color(c) => ctx.color(*c),
                TokenVal::Float(x) => ctx.len(*x),
                TokenVal::Text(x) => json!(x),
                TokenVal::Bool(x) => json!(x),
                TokenVal::Alias(id) => json!({"alias": id}),
            };
            json!({"modeId": mode, "value": value})
        })
        .collect();
    json!({"id": t.id, "name": t.name, "type": t.resolved_type, "values": values})
}

/// Emit platform JSON files for an index bundle into `<out_dir>/platforms/`.
pub fn emit(bundle_dir: &Path, out_dir: &Path, opts: &EmitOptions) -> Result<EmitReport> {
    if opts.scale <= 0.0 || opts.rem_base <= 0.0 {
        return Err(anyhow!("scale and rem-base must be positive"));
    }
    let bundle = load_bundle(bundle_dir)?;

    // Exclusion (explicit only): candidate subtrees out, counted.
    let mut excluded: HashSet<String> = HashSet::new();
    if opts.exclude_candidates {
        let by_id: HashMap<&str, &Ir> = bundle.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let mut stack: Vec<&str> = bundle
            .nodes
            .iter()
            .filter(|n| !n.candidate.is_empty())
            .map(|n| n.id.as_str())
            .collect();
        while let Some(id) = stack.pop() {
            if excluded.insert(id.to_string()) {
                if let Some(ir) = by_id.get(id) {
                    stack.extend(ir.children.iter().map(String::as_str));
                }
            }
        }
    }
    let kept: Vec<&Ir> = bundle.nodes.iter().filter(|n| !excluded.contains(&n.id)).collect();
    let kept_ids: HashSet<&str> = kept.iter().map(|n| n.id.as_str()).collect();
    let roots: Vec<&str> = kept
        .iter()
        .filter(|n| n.parent.as_deref().is_none_or(|p| !kept_ids.contains(p)))
        .map(|n| n.id.as_str())
        .collect();

    let platforms_dir = out_dir.join("platforms");
    std::fs::create_dir_all(&platforms_dir)?;
    let mut report = EmitReport {
        nodes_in: bundle.nodes.len(),
        nodes_out: kept.len(),
        excluded: excluded.len(),
        tokens: bundle.tokens.len(),
        files: Vec::new(),
    };
    for platform in &opts.platforms {
        let ctx = Ctx { platform: *platform, opts };
        let nodes: Vec<Value> = kept
            .iter()
            .map(|ir| {
                let kids: Vec<String> = ir
                    .children
                    .iter()
                    .filter(|c| kept_ids.contains(c.as_str()))
                    .cloned()
                    .collect();
                node_json(&ctx, ir, &kids)
            })
            .collect();
        let doc = json!({
            "format": "figemit",
            "formatVersion": 1,
            "platform": platform.name(),
            "unit": platform.unit(),
            "textUnit": platform.text_unit(),
            "colorFormat": platform.color_format(),
            "scale": opts.scale,
            "remBase": opts.rem_base,
            "excludeCandidates": opts.exclude_candidates,
            "nodeCount": kept.len(),
            "excludedCount": excluded.len(),
            "roots": roots,
            "tokens": bundle.tokens.iter().map(|t| token_json(&ctx, t)).collect::<Vec<_>>(),
            "nodes": nodes,
        });
        let path = platforms_dir.join(format!("{}.json", platform.name()));
        let text = serde_json::to_string(&doc)?;
        std::fs::write(&path, &text)?;
        report.files.push((platform.name().to_string(), path, text.len() as u64));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn red_half() -> Rgba {
        Rgba { r: 1.0, g: 0.0, b: 0.0, a: 0.5 }
    }

    #[test]
    fn color_orders() {
        // alpha 0.5 -> 0x80; CSS puts it last, Android/Compose first.
        assert_eq!(color_css(red_half()), "#FF000080");
        assert_eq!(color_android_xml(red_half()), "#80FF0000");
        assert_eq!(color_compose(red_half()), "0x80FF0000");
        let c = Rgba { r: 0.07450981, g: 0.09803922, b: 0.15294118, a: 1.0 };
        assert_eq!(color_css(c), "#131927FF");
        assert_eq!(color_compose(c), "0xFF131927");
    }

    #[test]
    fn unit_conversion() {
        let opts = EmitOptions::default();
        let web = Ctx { platform: Platform::Web, opts: &opts };
        assert_eq!(web.len(32.0), json!(2)); // 32px / 16 = 2rem
        assert_eq!(web.len(24.0), json!(1.5));
        let compose = Ctx { platform: Platform::Compose, opts: &opts };
        assert_eq!(compose.len(24.0), json!(24)); // dp, integral trimmed
        let scaled = EmitOptions { scale: 0.5, rem_base: 10.0, ..Default::default() };
        let web2 = Ctx { platform: Platform::Web, opts: &scaled };
        assert_eq!(web2.len(100.0), json!(5)); // 100*0.5/10
        assert_eq!(
            metric_json(&web, &Some(("RAW".to_string(), 1.05))),
            Some(json!({"ratio": 1.05}))
        );
        assert_eq!(
            metric_json(&web, &Some(("PIXELS".to_string(), 32.0))),
            Some(json!(2))
        );
        let ios = Ctx { platform: Platform::Ios, opts: &opts };
        assert_eq!(ios.color(red_half()), json!({"r": 1, "g": 0, "b": 0, "a": 0.5}));
    }

    fn write_bundle(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("index.jsonl"),
            concat!(
                "{\"id\":\"0:1\",\"parentId\":null,\"position\":\"a\",\"name\":\"Page\",\"type\":\"CANVAS\",\"canvas\":\"Page\",\"visible\":true,\"size\":{\"x\":0,\"y\":0},\"absoluteBoundingBox\":{\"x\":0,\"y\":0,\"width\":0,\"height\":0}}\n",
                "{\"id\":\"0:2\",\"parentId\":\"0:1\",\"position\":\"a\",\"name\":\"Btn\",\"type\":\"FRAME\",\"canvas\":\"Page\",\"visible\":true,\"size\":{\"x\":100,\"y\":40},\"absoluteBoundingBox\":{\"x\":10,\"y\":20,\"width\":100,\"height\":40}}\n",
                "{\"id\":\"0:3\",\"parentId\":\"0:2\",\"position\":\"a\",\"name\":\"Label\",\"type\":\"TEXT\",\"canvas\":\"Page\",\"visible\":true,\"size\":{\"x\":50,\"y\":20},\"absoluteBoundingBox\":{\"x\":10,\"y\":20,\"width\":50,\"height\":20}}\n",
                "{\"id\":\"0:4\",\"parentId\":\"0:1\",\"position\":\"b\",\"name\":\"dummy old\",\"type\":\"FRAME\",\"canvas\":\"Page\",\"visible\":false,\"size\":{\"x\":10,\"y\":10},\"absoluteBoundingBox\":{\"x\":0,\"y\":0,\"width\":10,\"height\":10}}\n",
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("nodes.jsonl"),
            concat!(
                "{\"guid\":{\"sessionID\":0,\"localID\":1},\"name\":\"Page\",\"type\":\"CANVAS\"}\n",
                "{\"guid\":{\"sessionID\":0,\"localID\":2},\"name\":\"Btn\",\"type\":\"FRAME\",\"opacity\":1,\"stackMode\":\"HORIZONTAL\",\"stackSpacing\":8,\"stackHorizontalPadding\":16,\"stackVerticalPadding\":8,\"cornerRadius\":4,\"fillPaints\":[{\"type\":\"SOLID\",\"color\":{\"r\":1,\"g\":0,\"b\":0,\"a\":0.5},\"opacity\":1,\"visible\":true}]}\n",
                "{\"guid\":{\"sessionID\":0,\"localID\":3},\"name\":\"Label\",\"type\":\"TEXT\",\"fontSize\":16,\"fontName\":{\"family\":\"Inter\",\"style\":\"Semi Bold\"},\"textData\":{\"characters\":\"Hi\"},\"lineHeight\":{\"units\":\"PIXELS\",\"value\":20},\"letterSpacing\":{\"units\":\"PERCENT\",\"value\":0}}\n",
                "{\"guid\":{\"sessionID\":0,\"localID\":4},\"name\":\"dummy old\",\"type\":\"FRAME\",\"visible\":false}\n",
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join("candidates.jsonl"),
            "{\"id\":\"0:4\",\"name\":\"dummy old\",\"type\":\"FRAME\",\"path\":\"Page / dummy old\",\"reasons\":[\"invisible\",\"name-keyword\"]}\n",
        )
        .unwrap();
    }

    #[test]
    fn emit_keeps_candidates_by_default_and_excludes_on_flag() {
        let base = std::env::temp_dir().join(format!("figemit-test-{}", std::process::id()));
        let bundle = base.join("bundle");
        write_bundle(&bundle);

        let out = base.join("out");
        let report = emit(&bundle, &out, &EmitOptions::default()).unwrap();
        assert_eq!(report.nodes_in, 4);
        assert_eq!(report.nodes_out, 4);
        assert_eq!(report.files.len(), 6);

        let web: Value = serde_json::from_str(&std::fs::read_to_string(out.join("platforms/web.json")).unwrap()).unwrap();
        assert_eq!(web["unit"], "rem");
        let btn = web["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "0:2").unwrap();
        assert_eq!(btn["fills"][0]["color"], "#FF000080");
        assert_eq!(btn["bbox"], json!([0.625, 1.25, 6.25, 2.5])); // px/16
        assert_eq!(btn["layout"]["gap"], json!(0.5));
        assert_eq!(btn["children"], json!(["0:3"]));
        let dummy = web["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "0:4").unwrap();
        assert_eq!(dummy["candidate"], json!(["invisible", "name-keyword"]));

        let compose: Value =
            serde_json::from_str(&std::fs::read_to_string(out.join("platforms/compose.json")).unwrap()).unwrap();
        let btn = compose["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "0:2").unwrap();
        assert_eq!(btn["fills"][0]["color"], "0x80FF0000");
        assert_eq!(btn["bbox"], json!([10, 20, 100, 40]));
        let label = compose["nodes"].as_array().unwrap().iter().find(|n| n["id"] == "0:3").unwrap();
        assert_eq!(label["text"]["fontSize"], json!(16));
        assert_eq!(label["text"]["letterSpacing"], json!({"percent": 0}));

        let out2 = base.join("out2");
        let opts = EmitOptions { exclude_candidates: true, ..Default::default() };
        let report = emit(&bundle, &out2, &opts).unwrap();
        assert_eq!(report.nodes_out, 3);
        assert_eq!(report.excluded, 1);
        let web: Value = serde_json::from_str(&std::fs::read_to_string(out2.join("platforms/web.json")).unwrap()).unwrap();
        assert_eq!(web["excludedCount"], json!(1));
        assert!(web["nodes"].as_array().unwrap().iter().all(|n| n["id"] != "0:4"));

        std::fs::remove_dir_all(&base).ok();
    }
}
