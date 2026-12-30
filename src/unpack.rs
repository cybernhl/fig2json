//! Streaming complete unpacker (redo stage 1).
//!
//! The upstream conversion path builds a whole `serde_json::Value` tree and
//! clones it through ~60 transformations; on a real 50MB `.fig` that OOMs
//! (verified 2026-12-30: killed at 6GB after 32s). This module instead
//! decodes the Kiwi message once and streams every nodeChange straight to
//! JSONL, without building a document tree or cloning values.
//!
//! Output (index bundle v1):
//! - `manifest.json` — format version, fig version, counts, meta.json
//! - `nodes.jsonl`   — one raw nodeChange per line, nothing dropped
//! - `blobs.jsonl`   — one blob per line, bytes as base64
//! - `assets/`       — images/<sha1> with sniffed extension, thumbnail.png
//! - `report.json`   — type histogram, exclusion candidates (marked, not
//!   deleted: visible=false), unknown/extra message fields and chunks

use anyhow::{anyhow, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use kiwi_schema::{Schema, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::path::Path;

#[derive(Debug, Default)]
pub struct UnpackReport {
    pub fig_version: u32,
    pub schema_defs: usize,
    pub nodes: usize,
    pub blobs: usize,
    pub blob_bytes: usize,
    pub images: usize,
    pub image_bytes: u64,
    pub text_nodes: usize,
    pub visible_false: usize,
    pub type_histogram: BTreeMap<String, usize>,
}

fn decompress(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return zstd::decode_all(bytes).context("zstd decompress");
    }
    let mut d = flate2::read::DeflateDecoder::new(bytes);
    let mut out = Vec::new();
    d.read_to_end(&mut out).context("deflate decompress")?;
    Ok(out)
}

fn write_json_string(w: &mut impl Write, s: &str) -> Result<()> {
    w.write_all(b"\"")?;
    for c in s.chars() {
        match c {
            '"' => w.write_all(b"\\\"")?,
            '\\' => w.write_all(b"\\\\")?,
            '\n' => w.write_all(b"\\n")?,
            '\r' => w.write_all(b"\\r")?,
            '\t' => w.write_all(b"\\t")?,
            c if (c as u32) < 0x20 => write!(w, "\\u{:04x}", c as u32)?,
            c => {
                let mut buf = [0u8; 4];
                w.write_all(c.encode_utf8(&mut buf).as_bytes())?;
            }
        }
    }
    w.write_all(b"\"")?;
    Ok(())
}

fn write_value(w: &mut impl Write, v: &Value) -> Result<()> {
    match v {
        Value::Bool(b) => write!(w, "{}", b)?,
        Value::Byte(n) => write!(w, "{}", n)?,
        Value::Int(n) => write!(w, "{}", n)?,
        Value::UInt(n) => write!(w, "{}", n)?,
        Value::Int64(n) => write!(w, "{}", n)?,
        Value::UInt64(n) => write!(w, "{}", n)?,
        Value::Float(f) => {
            if f.is_finite() {
                write!(w, "{}", f)?
            } else {
                w.write_all(b"null")?
            }
        }
        Value::String(s) => write_json_string(w, s)?,
        Value::Enum(_, variant) => write_json_string(w, variant)?,
        Value::Array(arr) => {
            w.write_all(b"[")?;
            for (i, item) in arr.iter().enumerate() {
                if i > 0 {
                    w.write_all(b",")?;
                }
                write_value(w, item)?;
            }
            w.write_all(b"]")?;
        }
        Value::Object(_, fields) => {
            let mut keys: Vec<&&str> = fields.keys().collect();
            keys.sort();
            w.write_all(b"{")?;
            for (i, k) in keys.iter().enumerate() {
                if i > 0 {
                    w.write_all(b",")?;
                }
                write_json_string(w, k)?;
                w.write_all(b":")?;
                write_value(w, &fields[*k])?;
            }
            w.write_all(b"}")?;
        }
    }
    Ok(())
}

fn get<'a>(v: &'a Value, field: &str) -> Option<&'a Value<'a>> {
    match v {
        Value::Object(_, fields) => fields.get(field),
        _ => None,
    }
}

fn sniff_ext(head: &[u8]) -> &'static str {
    if head.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if head.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else if head.starts_with(b"GIF8") {
        "gif"
    } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        "webp"
    } else if head.starts_with(b"<svg") || head.starts_with(b"<?xml") {
        "svg"
    } else {
        "bin"
    }
}

/// Unpack a `.fig` (ZIP container or bare canvas.fig) into `out_dir`.
pub fn unpack(fig_path: &Path, out_dir: &Path) -> Result<UnpackReport> {
    std::fs::create_dir_all(out_dir)?;
    let assets_dir = out_dir.join("assets");
    std::fs::create_dir_all(&assets_dir)?;

    let raw = std::fs::read(fig_path)
        .with_context(|| format!("read {}", fig_path.display()))?;

    let mut report = UnpackReport::default();
    let mut meta = String::new();
    let canvas: Vec<u8> = if raw.starts_with(b"PK\x03\x04") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(raw))?;
        let mut found = None;
        for i in 0..zip.len() {
            let mut e = zip.by_index(i)?;
            let name = e.name().to_string();
            if name == "canvas.fig" {
                let mut buf = Vec::new();
                e.read_to_end(&mut buf)?;
                found = Some(buf);
            } else if name == "meta.json" {
                e.read_to_string(&mut meta)?;
            } else if name == "thumbnail.png" {
                let mut buf = Vec::new();
                e.read_to_end(&mut buf)?;
                std::fs::write(assets_dir.join("thumbnail.png"), buf)?;
            } else if let Some(hash) = name.strip_prefix("images/") {
                if e.size() == 0 || hash.is_empty() {
                    continue;
                }
                let mut buf = Vec::new();
                e.read_to_end(&mut buf)?;
                let ext = sniff_ext(&buf[..buf.len().min(16)]);
                report.images += 1;
                report.image_bytes += buf.len() as u64;
                std::fs::write(assets_dir.join(format!("{}.{}", hash, ext)), buf)?;
            }
        }
        found.ok_or_else(|| anyhow!("canvas.fig not found in ZIP container"))?
    } else {
        raw
    };

    if canvas.len() < 12 || !canvas.starts_with(b"fig-kiwi") && !canvas.starts_with(b"fig-jam.") {
        return Err(anyhow!("not a fig-kiwi/fig-jam. canvas"));
    }
    report.fig_version = u32::from_le_bytes(canvas[8..12].try_into().unwrap());

    let mut chunks: Vec<&[u8]> = Vec::new();
    let mut off = 12usize;
    while off + 4 <= canvas.len() {
        let n = u32::from_le_bytes(canvas[off..off + 4].try_into().unwrap()) as usize;
        off += 4;
        if off + n > canvas.len() {
            return Err(anyhow!("chunk {} overruns canvas", chunks.len()));
        }
        chunks.push(&canvas[off..off + n]);
        off += n;
    }
    if chunks.len() < 2 {
        return Err(anyhow!("expected at least schema+data chunks, got {}", chunks.len()));
    }
    let extra_chunks = chunks.len() - 2;

    let schema_bytes = decompress(chunks[0])?;
    let data_bytes = decompress(chunks[1])?;
    drop(canvas);

    let schema = Schema::decode(&schema_bytes).map_err(|_| anyhow!("schema decode failed"))?;
    report.schema_defs = schema.defs.len();
    let root = schema
        .defs
        .iter()
        .find(|d| d.name == "Message" && d.fields.iter().any(|f| f.name == "nodeChanges"))
        .ok_or_else(|| anyhow!("Message def with nodeChanges not found"))?;
    let value = Value::decode(&schema, root.index, &data_bytes)
        .map_err(|_| anyhow!("message decode failed"))?;
    drop(data_bytes);
    drop(schema_bytes);

    let fields = match &value {
        Value::Object(_, f) => f,
        _ => return Err(anyhow!("message root is not an object")),
    };
    let extra_fields: Vec<&str> = fields
        .keys()
        .copied()
        .filter(|k| *k != "nodeChanges" && *k != "blobs")
        .collect();

    let nodes = match fields.get("nodeChanges") {
        Some(Value::Array(a)) => a,
        _ => return Err(anyhow!("no nodeChanges array")),
    };
    report.nodes = nodes.len();

    let out = File::create(out_dir.join("nodes.jsonl"))?;
    let mut w = BufWriter::with_capacity(1 << 20, out);
    for node in nodes {
        if let Some(Value::Enum(_, t)) = get(node, "type") {
            *report.type_histogram.entry(t.to_string()).or_default() += 1;
        }
        if get(node, "textData").is_some() {
            report.text_nodes += 1;
        }
        if let Some(Value::Bool(false)) = get(node, "visible") {
            report.visible_false += 1;
        }
        write_value(&mut w, node)?;
        w.write_all(b"\n")?;
    }
    w.flush()?;

    if let Some(Value::Array(blobs)) = fields.get("blobs") {
        report.blobs = blobs.len();
        let out = File::create(out_dir.join("blobs.jsonl"))?;
        let mut w = BufWriter::with_capacity(1 << 20, out);
        for (i, b) in blobs.iter().enumerate() {
            write!(w, "{{\"index\":{},\"bytesBase64\":", i)?;
            match get(b, "bytes") {
                Some(Value::Array(bytes)) => {
                    let raw: Vec<u8> = bytes
                        .iter()
                        .map(|v| match v {
                            Value::Byte(n) => *n,
                            Value::UInt(n) => *n as u8,
                            Value::Int(n) => *n as u8,
                            _ => 0,
                        })
                        .collect();
                    report.blob_bytes += raw.len();
                    write_json_string(&mut w, &STANDARD.encode(&raw))?;
                }
                _ => w.write_all(b"null")?,
            }
            w.write_all(b"}\n")?;
        }
        w.flush()?;
    }

    let index_stats = crate::index::build_index(nodes, out_dir)?;

    let manifest = serde_json::json!({
        "format": "figindex",
        "formatVersion": 1,
        "figVersion": report.fig_version,
        "schemaDefs": report.schema_defs,
        "nodes": report.nodes,
        "blobs": report.blobs,
        "blobBytes": report.blob_bytes,
        "images": report.images,
        "imageBytes": report.image_bytes,
        "meta": serde_json::from_str::<serde_json::Value>(meta.trim()).unwrap_or(serde_json::Value::Null),
    });
    std::fs::write(
        out_dir.join("manifest.json"),
        serde_json::to_string_pretty(&manifest)?,
    )?;

    let report_json = serde_json::json!({
        "typeHistogram": report.type_histogram,
        "textNodes": report.text_nodes,
        "exclusionCandidates": {
            "visibleFalse": report.visible_false,
            "byReason": index_stats.candidates,
            "note": "marked only in candidates.jsonl, nothing deleted",
        },
        "index": {
            "indexed": index_stats.indexed,
            "textEntries": index_stats.text_entries,
            "symbols": index_stats.symbols,
            "variables": index_stats.variables,
        },
        "extraChunks": extra_chunks,
        "extraMessageFields": extra_fields,
    });
    std::fs::write(
        out_dir.join("report.json"),
        serde_json::to_string_pretty(&report_json)?,
    )?;

    Ok(report)
}
