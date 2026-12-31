# fig2json redo plan

Restart point: kreako/fig2json 0.3.0 (`10b43ec`). The gen-1 REST-alignment
work (`352bd87`, `2fa2812`) is preserved on branch `archive/gen1-alignment`
as reference/history, not merged.

Evidence (2026-12-30, real 50MB .fig + same-version REST JSON):
gen-1 OOMs (6GB kill); streaming unpack finishes in ~11s with 100% node
coverage vs the .fig itself, and vs REST the only differences are
Internal Only Canvas (fig-only) and library symbol internals (REST-only).

## Stages

1. **Streaming complete unpack** — `fig2json <in.fig> <outdir> --unpack`
   Index bundle v1: manifest.json, nodes.jsonl (nothing dropped),
   blobs.jsonl (base64), assets/ (images + thumbnail), report.json
   (type histogram, exclusion candidates marked not deleted).
   Acceptance: real 50MB sample unpacks without OOM, node count matches
   nodeChanges exactly.
2. **Index completion** (done 2026-12-30) — parent/path/depth, absolute bbox, text.jsonl,
   components/componentSets/styles/variables tables, exclusion report
   (dummy/duplicate/overlay-covered candidates), coverage diff tool vs
   REST JSON.
3. **Platform emitter JSON** (done 2026-12-31) — from the index/IR, emit one trimmed JSON
   per platform (web / android-xml / compose / ios / cmp-kmp / desktop):
   colors already in platform order (CSS #RRGGBBAA vs 0xAARRGGBB),
   units converted (px/dp/pt/rem), only fields that platform needs.
   These small files are what the MCP half mounts and queries — the
   MCP server itself is the other half, not built in this repo; this
   repo only defines the emitter JSON shape it consumes.
   Landed: `src/emit.rs`, `fig2json <in.fig|bundle-dir> <outdir> --emit`
   (`--platforms/--scale/--rem-base/--exclude-candidates`), shape in
   `docs/EMIT.md`. Real 50MB sample: 50,521/50,521 nodes in every
   platform file, 13-14MB each (gzip ~1.24MB), 160 variable tokens;
   `--exclude-candidates` drops 18,702 candidate-subtree nodes -> ~8MB.
4. **Code emitters** (done 2026-12-31) — `fig2json <in.fig|bundle> <out>
   --codegen [--platforms compose,android-xml,web] [--frame id|name]`:
   per-top-level-frame Compose Kotlin / Android XML+colors.xml /
   HTML-CSS, VECTOR nodes -> SVG + VectorDrawable + ImageVector
   (deduplicated, nodeId mapping), image fills copied with rename
   table. Downgrades are comments, never silent. Shape in
   `docs/CODEGEN.md`. Real sample: 473 frames, vectors 7,497/7,501
   decoded (3,512 unique), 66 referenced images copied.
   SwiftUI not done (iOS emitter JSON exists from stage 3).
5. **Actions preprocessor** (done 2026-12-31) —
   `.github/workflows/preprocess.yml`: workflow_dispatch signed .fig
   URL -> index bundle + platform JSON artifact; or Figma file key
   (FIGMA_TOKEN secret) -> REST JSON only (no official .fig download;
   Tier-1 429 possible). Public-repo artifacts are public: real
   designs belong in a private repo.

Upstream conversion path stays untouched until stage 2 proves the index;
then it is removed or kept as `--export-json` compatibility.
