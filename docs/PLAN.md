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
2. **Index completion** — parent/path/depth, absolute bbox, text.jsonl,
   components/componentSets/styles/variables tables, exclusion report
   (dummy/duplicate/overlay-covered candidates), coverage diff tool vs
   REST JSON.
3. **MCP query layer** — outline/node/search/text/assets/component/query
   tools over the index bundle, each with a token budget; QuickJS as
   capped advanced mode; optional platform parameter returning
   already-specialized values.
4. **Platform emitters** — from the platform-agnostic IR: HTML/CSS,
   Android XML+res, Compose, SwiftUI, CMP+KMP commonMain, desktop.
   Color stored float RGBA; emitted CSS #RRGGBBAA vs Android/Compose
   0xAARRGGBB vs iOS component floats. Downgrades noted, never silent.
5. **Actions preprocessor** — workflow_dispatch file key (token in
   secrets) or signed .fig URL -> index bundle artifact for local MCP.
   Private repo / encryption required for real designs.

Upstream conversion path stays untouched until stage 2 proves the index;
then it is removed or kept as `--export-json` compatibility.
