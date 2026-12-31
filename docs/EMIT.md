# Platform emitter JSON (stage 3)

One trimmed JSON per platform, derived from the stage-1/2 index bundle.
These files are what the MCP half mounts and queries; the MCP server is
not in this repo — this document is the shape it consumes.

## Usage

```sh
# from a .fig (unpacks to <outdir> first, then emits)
fig2json input.fig <outdir> --emit

# from an existing index bundle directory
fig2json <bundle-dir> <outdir> --emit

# options
--platforms web,compose     # default: all six
--scale 0.5                 # fig px -> platform unit multiplier
--rem-base 16               # px per rem (web only)
--exclude-candidates        # drop candidate subtrees (default: keep, marked)
```

Output: `<outdir>/platforms/{web,android-xml,compose,ios,cmp-kmp,desktop}.json`
(compact JSON, one file per platform).

## Platforms

| platform    | unit | text unit | color format   |
|-------------|------|-----------|----------------|
| web         | rem  | rem       | `#RRGGBBAA`    |
| android-xml | dp   | sp        | `#AARRGGBB`    |
| compose     | dp   | sp        | `0xAARRGGBB`   |
| ios         | pt   | pt        | `{r,g,b,a}` float components |
| cmp-kmp     | dp   | sp        | `0xAARRGGBB`   |
| desktop     | px   | px        | `#RRGGBBAA`    |

Lengths are `figPx * scale`, divided by `remBase` for web. Colors are
converted from float RGBA only at emit time, in the platform's own
order (CSS alpha last, Android/Compose alpha first). Paint `opacity`
stays a separate field; it is not baked into the color alpha.

## File shape

```jsonc
{
  "format": "figemit",
  "formatVersion": 1,
  "platform": "compose",
  "unit": "dp", "textUnit": "sp", "colorFormat": "0xAARRGGBB",
  "scale": 1.0, "remBase": 16.0,
  "excludeCandidates": false,
  "nodeCount": 50521, "excludedCount": 0,
  "roots": ["0:0"],              // ids with no kept parent
  "tokens": [ /* variables, see below */ ],
  "nodes": [ /* flat, DFS document order */ ]
}
```

Nodes are flat (not nested) so an MCP query can index by `id` and walk
`children` / `parentId` without scanning a tree. Default-valued fields
are omitted (`visible: true`, `opacity: 1`, empty paints, …).

```jsonc
{
  "id": "0:2", "parentId": "0:1",
  "name": "Btn", "type": "FRAME",
  "canvas": "Page",              // only on CANVAS nodes
  "visible": false,              // only when false
  "opacity": 0.5,                // only when != 1
  "candidate": ["invisible"],    // exclusion reasons, when marked
  "bbox": [10, 20, 100, 40],     // absolute [x, y, width, height]
  "size": [100, 40],             // only when != bbox width/height
  "children": ["0:3"],           // in document order
  "fills":   [ { "type": "solid", "color": "0x80FF0000" } ],
  "strokes": [ /* paints */ ], "strokeWeight": 1, "strokeAlign": "INSIDE",
  "cornerRadius": 4,             // or "cornerRadii": {topLeft, topRight, bottomRight, bottomLeft}
  "effects": [ { "type": "DROP_SHADOW", "color": "…", "offset": {"x":0,"y":2}, "radius": 8 } ],
  "layout": {                    // auto-layout, when stackMode is set
    "direction": "row",          // row | column
    "gap": 8, "counterGap": 8,
    "padding": 16,               // number when uniform, else {top,right,bottom,left}
    "justify": "CENTER", "align": "CENTER", "wrap": true
  },
  "text": {
    "characters": "Hi", "fontFamily": "Inter", "fontStyle": "Semi Bold",
    "fontSize": 16,
    "lineHeight": 20,            // length | {"percent": 100} | {"ratio": 1.05}
    "letterSpacing": {"percent": 0},
    "align": "CENTER"
  },
  "symbolId": "34:817",          // INSTANCE -> component
  "constraints": ["SCALE", "MIN"], // [horizontal, vertical]
  "clipsContent": true
}
```

Paints: `solid` (with `color`), `gradient_linear` / `gradient_radial`
(with `stops: [{position, color}]`), `image` (with `imageHash` — the
sha1 file name under the bundle's `assets/`, plus `scaleMode`).
Non-default `opacity`, `visible: false` and `blendMode` are kept on the
paint. Nothing is silently dropped: invisible paints and exclusion
candidates stay, marked.

## Tokens

Figma variables, converted per platform (color variables in platform
color order, float variables as platform lengths):

```jsonc
{ "id": "397:2844", "name": "Color/Primary/Primary-50", "type": "COLOR",
  "values": [ { "modeId": "397:0", "value": "0xFFF6EDFE" } ] }
```

Alias values are `{ "alias": "<variable id>" }`.

## Exclusion candidates

By default every node is emitted; candidates carry
`"candidate": ["invisible" | "internal-canvas" | "name-keyword" |
"duplicate-sibling", …]` (from stage 2's `candidates.jsonl`).
`--exclude-candidates` removes candidate subtrees and reports the count
in `excludedCount`. There is no silent dropping in either mode.

## Not covered yet

Vector geometry / path commands, symbol overrides, component property
definitions and assignments, variable consumption bindings on nodes,
text style runs (mixed styles inside one text node), layout grids and
guides, export settings. Those stay in the index bundle
(`nodes.jsonl`) for the MCP half to fall back to.
