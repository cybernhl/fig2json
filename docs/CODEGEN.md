# Code emitters (stage 4) + Actions preprocessor (stage 5)

## Usage

```sh
fig2json <in.fig|bundle-dir> <outdir> --codegen
fig2json <bundle-dir> <outdir> --codegen --platforms compose,web --frame Home
```

Input contract: a stage-1/2 index bundle directory
(`index.jsonl` + `nodes.jsonl` + `blobs.jsonl` + `assets/`), or a
`.fig` (unpacked to `<outdir>/bundle` first). The MCP half can reuse
exactly this contract: mount the bundle, never embed fig2json.

## Output

```
<outdir>/
  compose/<Frame>.kt            # Box/Row/Column/Text, Color(0xAARRGGBB), dp/sp
  android-xml/layout/<frame>.xml
  android-xml/values/colors.xml # #AARRGGBB
  web/<frame>.html              # #RRGGBBAA, rem, flex for auto-layout
  assets/vectors/<name>.svg|.xml|<Name>.kt   # SVG / VectorDrawable / ImageVector
  assets/vectors/vectors.json   # nodeId -> {name, file}
  assets/images/<snake_name>.<ext>
  assets/images/images.json     # sha1 hash -> {file, nodeId, nodeName}
```

One file per top-level frame (FRAME/SYMBOL whose parent is a CANVAS).
Auto-layout becomes Row/Column/flex/LinearLayout; other children are
absolutely offset. Downgrades are comments in the output
(`// downgrade: ...` / `<!-- downgrade: ... -->`): gradient/pattern
fills, effects, INSTANCE internals (not expanded).

## Vector path format

VECTOR nodes carry `vectorData.vectorNetworkBlob` (index into
`blobs.jsonl`) and usually `fillGeometry`/`strokeGeometry`
`commandsBlob`. Decoders already in `src/blobs/parser.rs`:

- `parse_commands`: byte-tagged absolute commands
  (0=Z, 1=M, 2=L, 3=Q, 4=C; coordinates little-endian f32)
  -> flat JSON `["M",x,y,"L",x,y,...]`
- `parse_vector_network`: header (vertex/segment/region counts u32 LE),
  vertices (styleID u32, x/y f32), segments (styleID, start/end vertex
  + cubic control offsets dx/dy), regions (styleID<<1|windingRule,
  loops of segment indices)

`src/codegen.rs` converts either to SVG path data
(`commands_to_path` / `network_to_path`, loop-walking with segment
reversal), then emits SVG, VectorDrawable (`android:pathData`) and
Compose ImageVector (PathBuilder DSL) from the same path string.
Vectors are deduplicated by path+size+paint. Coordinates are in the
node's `normalizedSize` space (= viewBox/viewport).

MCP reuse: `fig_assets` can serve `assets/vectors/vectors.json`
(nodeId -> file) and the SVG/VD/ImageVector files directly; no
rendering or REST call needed for native vector icons.

## Actions preprocessor (stage 5)

`.github/workflows/preprocess.yml`, `workflow_dispatch` with either:

- `fig_url`: signed URL to a `.fig` -> full index bundle + platform
  JSON artifact (the real route), or
- `file_key`: Figma REST `GET /v1/files/:key` with `FIGMA_TOKEN`
  secret -> `rest.json` only. REST returns JSON, not `.fig`; there is
  no official .fig download endpoint, and GET file is Tier-1 rate
  limited (429 possible).

Privacy: artifacts of a public repo are public. Run real designs in a
private repo. No real sample is committed for CI; CI builds and runs
unit tests only.
