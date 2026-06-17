use crate::error::Result;
use serde_json::Value as JsonValue;
use serde_json::json;

/// Align specific fields with Figma REST API naming and structure
pub fn align_fields(tree: &mut JsonValue) -> Result<()> {
    transform_recursive(tree)
}

fn transform_recursive(value: &mut JsonValue) -> Result<()> {
    match value {
        JsonValue::Object(map) => {
            let is_node = map.contains_key("type");

            // 1. Auto Layout Mappings
            if let Some(mode) = map.remove("stackMode") {
                let mode_val = if let Some(s) = mode.as_str() { s.to_string() }
                              else { mode.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string() };
                map.insert("layoutMode".to_string(), json!(mode_val));
            }
            if let Some(spacing) = map.remove("stackSpacing") {
                map.insert("itemSpacing".to_string(), spacing);
            }
            // stackHorizontalPadding = paddingLeft; stackPaddingRight = paddingRight (separate fields)
            if let Some(h_pad) = map.remove("stackHorizontalPadding") {
                map.insert("paddingLeft".to_string(), h_pad);
            }
            if let Some(r_pad) = map.remove("stackPaddingRight") {
                map.insert("paddingRight".to_string(), r_pad);
            }
            // stackVerticalPadding = paddingTop; stackPaddingBottom = paddingBottom (separate fields)
            if let Some(v_pad) = map.remove("stackVerticalPadding") {
                map.insert("paddingTop".to_string(), v_pad);
            }
            if let Some(b_pad) = map.remove("stackPaddingBottom") {
                map.insert("paddingBottom".to_string(), b_pad);
            }
            // stackWrap → layoutWrap; when WRAP, emit counterAxisSpacing and counterAxisAlignContent
            if let Some(wrap) = map.remove("stackWrap") {
                let wrap_val = if let Some(s) = wrap.as_str() { s.to_string() }
                               else { wrap.get("value").and_then(|v| v.as_str()).unwrap_or("NO_WRAP").to_string() };
                map.insert("layoutWrap".to_string(), json!(wrap_val));
                if wrap_val == "WRAP" {
                    // counterAxisSpacing: null means use itemSpacing; explicit value uses that value
                    let counter_spacing = match map.remove("stackCounterSpacing") {
                        Some(v) if v.is_null() => map.get("itemSpacing").cloned(),
                        Some(v) => Some(v),
                        None => None,
                    };
                    if let Some(cs) = counter_spacing {
                        map.insert("counterAxisSpacing".to_string(), cs);
                    }
                    if !map.contains_key("counterAxisAlignContent") {
                        map.insert("counterAxisAlignContent".to_string(), json!("AUTO"));
                    }
                } else {
                    map.remove("stackCounterSpacing");
                }
            } else {
                map.remove("stackCounterSpacing");
            }

            // 2. Extract Text Characters and Style
            let mut extracted_chars = None;
            let mut extracted_style = None;
            let mut extracted_line_types: Option<Vec<JsonValue>> = None;
            let mut extracted_line_indentations: Option<Vec<JsonValue>> = None;
            if let Some(text_data) = map.get("textData") {
                extracted_chars = text_data.get("characters").cloned();
                if let Some(style) = text_data.get("style") {
                    let mut s_obj = style.as_object().cloned().unwrap_or_default();
                    if let Some(f) = s_obj.remove("family") { s_obj.insert("fontFamily".to_string(), f); }
                    if let Some(p) = s_obj.remove("postscript") { s_obj.insert("fontPostScriptName".to_string(), p); }
                    extracted_style = Some(JsonValue::Object(s_obj));
                }
                // Extract lineTypes and lineIndentations from textData.lines
                if let Some(lines) = text_data.get("lines").and_then(|v| v.as_array()) {
                    let mut line_types = Vec::new();
                    let mut line_indents = Vec::new();
                    for line in lines {
                        let lt = line.get("lineType")
                            .and_then(|v| v.as_str())
                            .map(|s| json!(kiwi_line_type_to_api(s)))
                            .unwrap_or(json!("NONE"));
                        line_types.push(lt);
                        let indent = line.get("indentationLevel").cloned().unwrap_or(json!(0));
                        line_indents.push(indent);
                    }
                    if !line_types.is_empty() {
                        extracted_line_types = Some(line_types);
                        extracted_line_indentations = Some(line_indents);
                    }
                }
            }
            if let Some(c) = extracted_chars { map.insert("characters".to_string(), c); }
            if let Some(s) = extracted_style { map.insert("style".to_string(), s); }
            if let Some(lts) = extracted_line_types { map.insert("lineTypes".to_string(), JsonValue::Array(lts)); }
            if let Some(lis) = extracted_line_indentations { map.insert("lineIndentations".to_string(), JsonValue::Array(lis)); }

            // 2a. TEXT-specific defaults for fields always emitted by official API
            let is_text_node = map.get("type").and_then(|v| v.as_str()) == Some("TEXT");
            if is_text_node {
                if !map.contains_key("characterStyleOverrides") {
                    map.insert("characterStyleOverrides".to_string(), json!([]));
                }
                if !map.contains_key("styleOverrideTable") {
                    map.insert("styleOverrideTable".to_string(), json!({}));
                }
                // Assemble style from top-level font fields when textData has no style
                if !map.contains_key("style") {
                    let mut s_obj = serde_json::Map::new();
                    if let Some(fn_val) = map.get("fontName") {
                        if let Some(family) = fn_val.get("family") { s_obj.insert("fontFamily".to_string(), family.clone()); }
                        if let Some(ps) = fn_val.get("postscript") { s_obj.insert("fontPostScriptName".to_string(), ps.clone()); }
                        if let Some(st) = fn_val.get("style") { s_obj.insert("fontStyle".to_string(), st.clone()); }
                    }
                    if let Some(v) = map.get("fontSize") { s_obj.insert("fontSize".to_string(), v.clone()); }
                    if let Some(v) = map.get("textAlignHorizontal") { s_obj.insert("textAlignHorizontal".to_string(), v.clone()); }
                    if let Some(v) = map.get("textAlignVertical") { s_obj.insert("textAlignVertical".to_string(), v.clone()); }
                    if let Some(v) = map.get("textAutoResize") { s_obj.insert("textAutoResize".to_string(), v.clone()); }
                    if let Some(ls) = map.get("letterSpacing") {
                        let val = ls.get("value").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        s_obj.insert("letterSpacing".to_string(), json!(val));
                    }
                    if let Some(lh) = map.get("lineHeight") {
                        let units = lh.get("units").and_then(|v| v.as_str()).unwrap_or("AUTO");
                        let val = lh.get("value").and_then(|v| v.as_f64());
                        s_obj.insert("lineHeightUnit".to_string(), json!(units));
                        if let Some(v) = val {
                            match units {
                                "PIXELS" => { s_obj.insert("lineHeightPx".to_string(), json!(v)); }
                                "PERCENT" => { s_obj.insert("lineHeightPercent".to_string(), json!(v)); }
                                _ => {}
                            }
                        }
                    }
                    if !s_obj.is_empty() { map.insert("style".to_string(), JsonValue::Object(s_obj)); }
                }
            }

            // 2b. layoutVersion from textUserLayoutVersion (TEXT nodes only)
            if let Some(v) = map.remove("textUserLayoutVersion") {
                map.insert("layoutVersion".to_string(), v);
            }

            // 3. Instance componentId & overrides
            let mut symbol_info = None;
            if let Some(symbol_data) = map.get("symbolData") {
                let mut cid = None;
                if let Some(sid) = symbol_data.get("symbolID") {
                    cid = if let Some(guid) = sid.get("guid") {
                        // Structure: {guid: {sessionID, localID}}
                        let s = guid.get("sessionID").and_then(|v| v.as_u64()).unwrap_or(0);
                        let l = guid.get("localID").and_then(|v| v.as_u64()).unwrap_or(0);
                        Some(format!("{}:{}", s, l))
                    } else if sid.get("sessionID").is_some() || sid.get("localID").is_some() {
                        // Structure: {sessionID, localID} (no guid wrapper)
                        let s = sid.get("sessionID").and_then(|v| v.as_u64()).unwrap_or(0);
                        let l = sid.get("localID").and_then(|v| v.as_u64()).unwrap_or(0);
                        Some(format!("{}:{}", s, l))
                    } else {
                        sid.as_str().map(|s| s.to_string())
                    };
                }
                let ovr = symbol_data.get("symbolOverrides").cloned();
                symbol_info = Some((cid, ovr));
            }
            if let Some((cid, ovr)) = symbol_info {
                if let Some(c) = cid { map.insert("componentId".to_string(), json!(c)); }
                if let Some(o) = ovr { map.insert("overrides".to_string(), o); }
            }

            // 4. Constraints Assembly
            // Official API emits constraints for all nodes except DOCUMENT, CANVAS, SECTION
            let h_const = map.remove("horizontalConstraint");
            let v_const = map.remove("verticalConstraint");
            if !map.contains_key("constraints") {
                let node_type = map.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let needs_constraints = !matches!(node_type, "DOCUMENT" | "CANVAS" | "SECTION" | "");
                if h_const.is_some() || v_const.is_some() {
                    let h_val = h_const.and_then(|v| if v.is_string() { Some(v) } else { v.get("value").cloned() }).unwrap_or(json!("LEFT"));
                    let v_val = v_const.and_then(|v| if v.is_string() { Some(v) } else { v.get("value").cloned() }).unwrap_or(json!("TOP"));
                    map.insert("constraints".to_string(), json!({ "horizontal": h_val, "vertical": v_val }));
                } else if needs_constraints {
                    map.insert("constraints".to_string(), json!({ "horizontal": "LEFT", "vertical": "TOP" }));
                }
            }

            // 4b. Extract cornerRadius for VECTOR nodes from vectorData.styleOverrideTable
            // when no top-level cornerRadius is present. Figma stores per-vertex corner radii
            // in the styleOverrideTable; the API emits the common value as the node's cornerRadius.
            if map.get("type").and_then(|v| v.as_str()) == Some("VECTOR") && !map.contains_key("cornerRadius") {
                if let Some(sot) = map.get("vectorData").and_then(|vd| vd.get("styleOverrideTable")).and_then(|v| v.as_array()) {
                    let cr_vals: Vec<f64> = sot.iter()
                        .filter_map(|entry| entry.get("cornerRadius").and_then(|v| v.as_f64()))
                        .collect();
                    if !cr_vals.is_empty() {
                        let max_cr = cr_vals.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
                        if max_cr > 0.0 {
                            map.insert("cornerRadius".to_string(), json!(max_cr));
                        }
                    }
                }
            }

            // 5. Rectangle Corner Radii
            let has_independent_corners = map.contains_key("rectangleTopLeftCornerRadius")
                || map.contains_key("rectangleTopRightCornerRadius")
                || map.contains_key("rectangleBottomRightCornerRadius")
                || map.contains_key("rectangleBottomLeftCornerRadius");
            if has_independent_corners {
                let tl = map.get("rectangleTopLeftCornerRadius").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let tr = map.get("rectangleTopRightCornerRadius").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let br = map.get("rectangleBottomRightCornerRadius").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let bl = map.get("rectangleBottomLeftCornerRadius").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let has_any = tl != 0.0 || tr != 0.0 || br != 0.0 || bl != 0.0;
                if has_any {
                    if (tl - tr).abs() < f64::EPSILON && (tr - br).abs() < f64::EPSILON && (br - bl).abs() < f64::EPSILON {
                        // All four equal → official API uses single cornerRadius
                        if !map.contains_key("cornerRadius") {
                            map.insert("cornerRadius".to_string(), json!(tl));
                        }
                    } else {
                        map.insert("rectangleCornerRadii".to_string(), json!([tl, tr, br, bl]));
                    }
                }
            }

            // 6. Clips Content
            if let Some(mask_disabled) = map.remove("frameMaskDisabled") {
                let disabled = if let Some(b) = mask_disabled.as_bool() { b }
                              else { mask_disabled.get("value").and_then(|v| v.as_bool()).unwrap_or(false) };
                map.insert("clipsContent".to_string(), json!(!disabled));
            }

            // 7. Bound Variables
            if let Some(var_map) = map.remove("variableConsumptionMap") {
                let mut bound_vars = serde_json::Map::new();
                let mut radii_vars = serde_json::Map::new();
                if let Some(entries) = var_map.get("entries").and_then(|v| v.as_array()) {
                    for entry in entries {
                        if let (Some(field), Some(data)) = (entry.get("variableField"), entry.get("variableData")) {
                            let field_name = if let Some(s) = field.as_str() { s.to_string() }
                                            else { field.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string() };
                            if let Some(alias_obj) = convert_to_official_alias(data) {
                                match field_name.as_str() {
                                    "FILLPaints" | "FILLS" | "fills" => { bound_vars.insert("fills".to_string(), json!([alias_obj])); },
                                    "STROKEPaints" | "STROKES" | "strokes" => { bound_vars.insert("strokes".to_string(), json!([alias_obj])); },
                                    "CORNER_RADIUS" | "cornerRadius" => { bound_vars.insert("cornerRadius".to_string(), alias_obj); },
                                    "RECTANGLE_TOP_LEFT_CORNER_RADIUS" => { radii_vars.insert("RECTANGLE_TOP_LEFT_CORNER_RADIUS".to_string(), alias_obj); },
                                    "RECTANGLE_TOP_RIGHT_CORNER_RADIUS" => { radii_vars.insert("RECTANGLE_TOP_RIGHT_CORNER_RADIUS".to_string(), alias_obj); },
                                    "RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS" => { radii_vars.insert("RECTANGLE_BOTTOM_LEFT_CORNER_RADIUS".to_string(), alias_obj); },
                                    "RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS" => { radii_vars.insert("RECTANGLE_BOTTOM_RIGHT_CORNER_RADIUS".to_string(), alias_obj); },
                                    _ => { bound_vars.insert(field_name.to_lowercase(), alias_obj); }
                                }
                            }
                        }
                    }
                }
                if !radii_vars.is_empty() { bound_vars.insert("rectangleCornerRadii".to_string(), JsonValue::Object(radii_vars)); }
                if !bound_vars.is_empty() { map.insert("boundVariables".to_string(), JsonValue::Object(bound_vars)); }
            }

            // 7a. Bound Variables (Paint level)
            if let Some(color_var) = map.remove("colorVar") {
                if let Some(official_var) = convert_to_official_alias(&color_var) {
                    let mut bound_vars = serde_json::Map::new();
                    bound_vars.insert("color".to_string(), official_var);
                    map.insert("boundVariables".to_string(), JsonValue::Object(bound_vars));
                }
            }

            // 7b. Build node-level boundVariables.fills/strokes from paint-level colorVars.
            // Must run before recursion so colorVar still exists on paint objects.
            // Solid fills: colorVar at paint level. Gradient fills: colorVar in stopsVar[N].colorVar.
            if is_node {
                let extract_paint_vars = |paints: &[JsonValue]| -> Vec<JsonValue> {
                    paints.iter().flat_map(|p| {
                        // Solid fill: top-level colorVar
                        let top = p.get("colorVar")
                            .and_then(|cv| convert_to_official_alias(cv))
                            .into_iter();
                        // Gradient fill: stopsVar[N].colorVar
                        let stops = p.get("stopsVar")
                            .and_then(|sv| sv.as_array())
                            .map(|arr| arr.iter()
                                .filter_map(|s| s.get("colorVar").and_then(|cv| convert_to_official_alias(cv)))
                                .collect::<Vec<_>>())
                            .unwrap_or_default();
                        top.chain(stops.into_iter())
                    }).collect()
                };
                let fill_vars: Vec<JsonValue> = map.get("fillPaints")
                    .or_else(|| map.get("fills"))
                    .and_then(|v| v.as_array())
                    .map(|paints| extract_paint_vars(paints))
                    .unwrap_or_default();
                let stroke_vars: Vec<JsonValue> = map.get("strokePaints")
                    .or_else(|| map.get("strokes"))
                    .and_then(|v| v.as_array())
                    .map(|paints| extract_paint_vars(paints))
                    .unwrap_or_default();
                if !fill_vars.is_empty() || !stroke_vars.is_empty() {
                    let mut bv = map.get("boundVariables").and_then(|v| v.as_object()).cloned().unwrap_or_default();
                    if !fill_vars.is_empty() && !bv.contains_key("fills") {
                        bv.insert("fills".to_string(), JsonValue::Array(fill_vars));
                    }
                    if !stroke_vars.is_empty() && !bv.contains_key("strokes") {
                        bv.insert("strokes".to_string(), JsonValue::Array(stroke_vars));
                    }
                    if !bv.is_empty() { map.insert("boundVariables".to_string(), JsonValue::Object(bv)); }
                }
            }

            // 8. backgroundColor (Synthesis from fills) for frame-like nodes
            const FRAME_LIKE: &[&str] = &["FRAME", "COMPONENT", "INSTANCE", "COMPONENT_SET"];
            if FRAME_LIKE.contains(&map.get("type").and_then(|v| v.as_str()).unwrap_or("")) {
                if let Some(fills) = map.get("fills").and_then(|v| v.as_array()) {
                    if let Some(first_fill) = fills.first() {
                        if first_fill.get("type").and_then(|v| v.as_str()) == Some("SOLID") {
                            if let Some(color) = first_fill.get("color") {
                                map.insert("backgroundColor".to_string(), color.clone());
                            }
                        }
                    }
                }
                if !map.contains_key("backgroundColor") {
                    map.insert("backgroundColor".to_string(), json!({"r": 0.0, "g": 0.0, "b": 0.0, "a": 0.0}));
                }
            }

            // 9. Styles Mapping
            let mut styles_obj = serde_json::Map::new();
            for (old, new) in [("styleIdForFill", "fill"), ("styleIdForText", "text"), ("styleIdForStrokeFill", "stroke"), ("styleIdForEffect", "effect")] {
                if let Some(sid) = map.remove(old) {
                    let id_str = if let Some(guid) = sid.get("guid") {
                        // Structure: {guid: {sessionID, localID}}
                        let s = guid.get("sessionID").and_then(|v| v.as_u64()).unwrap_or(0);
                        let l = guid.get("localID").and_then(|v| v.as_u64()).unwrap_or(0);
                        Some(format!("{}:{}", s, l))
                    } else if let Some(asset_ref) = sid.get("assetRef") {
                        // Structure: {assetRef: {key: "...", version: "sessionID:localID"}}
                        // The version field holds the style node GUID in "session:local" format.
                        asset_ref.get("version").and_then(|v| v.as_str()).map(|s| s.to_string())
                    } else {
                        sid.as_str().map(|s| s.to_string())
                    };
                    if let Some(id) = id_str { styles_obj.insert(new.to_string(), json!(id)); }
                }
            }
            if !styles_obj.is_empty() { map.insert("styles".to_string(), JsonValue::Object(styles_obj)); }

            // 9b. strokeDashes from dashPattern
            if let Some(dp) = map.remove("dashPattern") {
                map.insert("strokeDashes".to_string(), dp);
            }

            // 9c. strokeMiterAngle from miterLimit: miterLimit = 1/sin(theta/2) → theta = 2*arcsin(1/miterLimit) degrees
            if let Some(ml) = map.remove("miterLimit") {
                if let Some(limit) = ml.as_f64() {
                    if limit > 1.0 {
                        let theta_deg = 2.0 * (1.0 / limit).asin().to_degrees();
                        map.insert("strokeMiterAngle".to_string(), json!(theta_deg));
                    }
                }
            }

            // 10. Interactions & Prototypes
            if let Some(proto) = map.remove("prototypeInteractions") { map.insert("interactions".to_string(), proto); }

            // 10a1. minWidth/minHeight from minSize {value: {x, y}}
            if let Some(ms) = map.remove("minSize") {
                let x = ms.get("value").and_then(|v| v.get("x")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = ms.get("value").and_then(|v| v.get("y")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                if x > 0.0 { map.insert("minWidth".to_string(), json!(x)); }
                if y > 0.0 { map.insert("minHeight".to_string(), json!(y)); }
            }
            if let Some(ms) = map.remove("maxSize") {
                let x = ms.get("value").and_then(|v| v.get("x")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let y = ms.get("value").and_then(|v| v.get("y")).and_then(|v| v.as_f64()).unwrap_or(0.0);
                if x > 0.0 { map.insert("maxWidth".to_string(), json!(x)); }
                if y > 0.0 { map.insert("maxHeight".to_string(), json!(y)); }
            }

            // 10a. layoutPositioning: "ABSOLUTE" when stackPositioning=ABSOLUTE
            if let Some(sp) = map.remove("stackPositioning") {
                let val = if let Some(s) = sp.as_str() { s.to_string() }
                          else { sp.get("value").and_then(|v| v.as_str()).unwrap_or("").to_string() };
                if val == "ABSOLUTE" {
                    map.insert("layoutPositioning".to_string(), json!("ABSOLUTE"));
                }
            }

            // 10b. individualStrokeWeights from borderStrokeWeightsIndependent + border*Weight fields
            if map.get("borderStrokeWeightsIndependent").and_then(|v| v.as_bool()).unwrap_or(false) {
                let top = map.get("borderTopWeight").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let right = map.get("borderRightWeight").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let bottom = map.get("borderBottomWeight").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let left = map.get("borderLeftWeight").and_then(|v| v.as_f64()).unwrap_or(0.0);
                map.insert("individualStrokeWeights".to_string(), json!({"top": top, "right": right, "bottom": bottom, "left": left}));
            }
            map.remove("borderStrokeWeightsIndependent");
            map.remove("borderTopWeight");
            map.remove("borderRightWeight");
            map.remove("borderBottomWeight");
            map.remove("borderLeftWeight");

            // 11. Layout Alignment / Grow / Sizing / Axis Alignment
            if let Some(align) = map.remove("stackChildAlignSelf") { map.insert("layoutAlign".to_string(), align); }
            if let Some(grow) = map.remove("stackChildPrimaryGrow") { map.insert("layoutGrow".to_string(), grow); }

            // 11a. layoutSizingHorizontal / layoutSizingVertical
            // stackPrimarySizing/stackCounterSizing direction depends on layoutMode (already set in step 1)
            let layout_mode_str = map.get("layoutMode").and_then(|v| v.as_str()).map(|s| s.to_string());
            let primary_sizing = map.remove("stackPrimarySizing");
            let counter_sizing = map.remove("stackCounterSizing");
            if let Some(ref mode) = layout_mode_str {
                let p_api = primary_sizing.as_ref().and_then(|v| v.as_str()).map(kiwi_size_to_api);
                let c_api = counter_sizing.as_ref().and_then(|v| v.as_str()).map(kiwi_size_to_api);
                match mode.as_str() {
                    "HORIZONTAL" => {
                        if let Some(h) = p_api { map.insert("layoutSizingHorizontal".to_string(), json!(h)); }
                        if let Some(v) = c_api { map.insert("layoutSizingVertical".to_string(), json!(v)); }
                    }
                    "VERTICAL" => {
                        if let Some(v) = p_api { map.insert("layoutSizingVertical".to_string(), json!(v)); }
                        if let Some(h) = c_api { map.insert("layoutSizingHorizontal".to_string(), json!(h)); }
                    }
                    _ => {}
                }
            }

            // 11b. primaryAxisAlignItems / counterAxisAlignItems
            if let Some(pai) = map.remove("stackPrimaryAlignItems") {
                map.insert("primaryAxisAlignItems".to_string(), pai);
            }
            if let Some(cai) = map.remove("stackCounterAlignItems") {
                map.insert("counterAxisAlignItems".to_string(), cai);
            }

            // 12. Property arrays (Node level only)
            if is_node {
                for arr_field in ["fills", "strokes", "effects", "interactions"] {
                    if !map.contains_key(arr_field) { map.insert(arr_field.to_string(), json!([])); }
                }
                // Container nodes always emit children (empty array when they have none)
                const CONTAINER_TYPES: &[&str] = &[
                    "DOCUMENT", "CANVAS", "FRAME", "GROUP", "COMPONENT",
                    "COMPONENT_SET", "INSTANCE", "BOOLEAN_OPERATION",
                ];
                let ntype = map.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if CONTAINER_TYPES.contains(&ntype) && !map.contains_key("children") {
                    map.insert("children".to_string(), json!([]));
                }
            }

            // 12a. background: official API includes it for frame-like nodes (= same content as fills)
            let frame_types = ["FRAME", "COMPONENT", "INSTANCE", "COMPONENT_SET"];
            if frame_types.contains(&map.get("type").and_then(|v| v.as_str()).unwrap_or("")) {
                if !map.contains_key("background") {
                    if let Some(fills) = map.get("fills").cloned() {
                        map.insert("background".to_string(), fills);
                    }
                }
            }

            // 13. Cleanup
            map.remove("parameterConsumptionMap");
            map.remove("derivedSymbolData");
            map.remove("sharedSymbolVersion");

            // Recurse
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                if let Some(val) = map.get_mut(&key) { transform_recursive(val)?; }
            }
        }
        JsonValue::Array(arr) => {
            for val in arr.iter_mut() { transform_recursive(val)?; }
        }
        _ => {}
    }
    Ok(())
}

fn kiwi_size_to_api(s: &str) -> &str {
    match s {
        "RESIZE_TO_FIT_WITH_IMPLICIT_SIZE" | "RESIZE_TO_FIT" => "HUG",
        other => other,
    }
}

fn kiwi_line_type_to_api(s: &str) -> &str {
    match s {
        "PLAIN" => "NONE",
        other => other,
    }
}

fn convert_to_official_alias(internal_var: &JsonValue) -> Option<JsonValue> {
    if let Some(obj) = internal_var.as_object() {
        let is_alias = obj.get("dataType").and_then(|v| {
            if let Some(s) = v.as_str() { Some(s == "ALIAS") }
            else { v.get("value").and_then(|v2| v2.as_str()).map(|s| s == "ALIAS") }
        }).unwrap_or(false);

        if is_alias {
            let val_obj = obj.get("value")?;
            let alias_obj = val_obj.get("alias")?;
            let var_id = if let Some(id) = alias_obj.get("id").and_then(|v| v.as_str()) {
                if id.starts_with("VariableID:") { id.to_string() } else { format!("VariableID:{}", id) }
            } else if let Some(guid) = alias_obj.get("guid") {
                let s = guid.get("sessionID").and_then(|v| v.as_u64()).unwrap_or(0);
                let l = guid.get("localID").and_then(|v| v.as_u64()).unwrap_or(0);
                format!("VariableID:{}:{}", s, l)
            } else if let Some(asset_ref) = alias_obj.get("assetRef") {
                // External library variable: VariableID:{key}/{version}
                let key = asset_ref.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let ver = asset_ref.get("version").and_then(|v| v.as_str()).unwrap_or("");
                format!("VariableID:{}/{}", key, ver)
            } else { return None; };
            return Some(json!({ "type": "VARIABLE_ALIAS", "id": var_id }));
        }
    }
    None
}
