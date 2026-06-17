use crate::error::Result;
use serde_json::{Value as JsonValue, json};

/// Inject Figma REST API default values for fields that the Kiwi .fig binary
/// format omits when they equal the default, but the official REST API always emits.
///
/// Must run AFTER simplify_enums and align_fields so that:
/// - enum objects are already simplified to strings
/// - layoutMode is already set (renamed from stackMode)
/// - layoutGrow / layoutAlign already set for non-default children
pub fn inject_api_defaults(tree: &mut JsonValue) -> Result<()> {
    inject_recursive(tree, false, "")
}

/// `parent_has_layout_mode` — true when the immediate parent is an auto-layout frame.
/// `parent_layout_mode`     — "HORIZONTAL" | "VERTICAL" (direction of the auto-layout parent).
fn inject_recursive(value: &mut JsonValue, parent_has_layout_mode: bool, parent_layout_mode: &str) -> Result<()> {
    match value {
        JsonValue::Object(map) => {
            let node_type = map.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
            // Exclude paint variable alias objects ({id, type:"VARIABLE_ALIAS"}) from node processing
            let is_node = map.contains_key("id") && !node_type.is_empty() && node_type != "VARIABLE_ALIAS";

            if is_node {
                // blendMode: Kiwi stores only non-default values.
                // Official API emits PASS_THROUGH for virtually every node.
                if !map.contains_key("blendMode") {
                    map.insert("blendMode".to_string(), json!("PASS_THROUGH"));
                }

                // scrollBehavior: Kiwi stores "FIXED_WHEN_CHILD_OF_SCROLLING_FRAME" for non-default
                // nodes; default is "SCROLLS". Official API maps the non-default to "FIXED"
                // and also emits isFixed: true for those nodes.
                match map.get("scrollBehavior").and_then(|v| v.as_str()) {
                    Some("FIXED_WHEN_CHILD_OF_SCROLLING_FRAME") => {
                        map.insert("scrollBehavior".to_string(), json!("FIXED"));
                        if !map.contains_key("isFixed") {
                            map.insert("isFixed".to_string(), json!(true));
                        }
                    }
                    None => {
                        map.insert("scrollBehavior".to_string(), json!("SCROLLS"));
                    }
                    _ => {}
                }

                // complexStrokeProperties: not in Kiwi; official API always emits {"strokeType":"BASIC"}.
                if !map.contains_key("complexStrokeProperties") {
                    map.insert("complexStrokeProperties".to_string(), json!({"strokeType": "BASIC"}));
                }

                // cornerSmoothing: Kiwi stores only non-zero; official API always emits 0.0 for shape/frame nodes.
                const CORNER_SMOOTHING_TYPES: &[&str] = &[
                    "FRAME", "RECTANGLE", "VECTOR", "INSTANCE", "COMPONENT",
                    "COMPONENT_SET", "GROUP", "STAR", "REGULAR_POLYGON", "BOOLEAN_OPERATION",
                ];
                if CORNER_SMOOTHING_TYPES.contains(&node_type.as_str()) && !map.contains_key("cornerSmoothing") {
                    map.insert("cornerSmoothing".to_string(), json!(0.0));
                }

                // layoutWrap: auto-layout containers default to NO_WRAP.
                if map.contains_key("layoutMode") && !map.contains_key("layoutWrap") {
                    map.insert("layoutWrap".to_string(), json!("NO_WRAP"));
                }

                // layoutGrow / layoutAlign: defaults for children of auto-layout frames.
                if parent_has_layout_mode {
                    if !map.contains_key("layoutGrow") {
                        map.insert("layoutGrow".to_string(), json!(0));
                    }
                    if !map.contains_key("layoutAlign") {
                        map.insert("layoutAlign".to_string(), json!("INHERIT"));
                    }
                }

                // layoutSizingHorizontal / layoutSizingVertical for auto-layout containers:
                // When stackPrimarySizing/CounterSizing is absent, the Kiwi default is HUG.
                if map.contains_key("layoutMode") {
                    let layout_mode = map.get("layoutMode").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    // Primary axis absent → HUG (shrink-wrap); counter axis absent → FIXED.
                    // This matches Figma's Kiwi encoding where stackCounterSizing is only
                    // stored when it's explicitly HUG; absence means the designer set a fixed width/height.
                    match layout_mode.as_str() {
                        "HORIZONTAL" => {
                            if !map.contains_key("layoutSizingHorizontal") {
                                map.insert("layoutSizingHorizontal".to_string(), json!("HUG"));  // primary default
                            }
                            if !map.contains_key("layoutSizingVertical") {
                                map.insert("layoutSizingVertical".to_string(), json!("FIXED"));  // counter default
                            }
                        }
                        "VERTICAL" => {
                            if !map.contains_key("layoutSizingVertical") {
                                map.insert("layoutSizingVertical".to_string(), json!("HUG"));    // primary default
                            }
                            if !map.contains_key("layoutSizingHorizontal") {
                                map.insert("layoutSizingHorizontal".to_string(), json!("FIXED")); // counter default
                            }
                        }
                        _ => {}
                    }
                }

                // primaryAxisSizingMode / counterAxisSizingMode: legacy aliases for primary/counter axis sizing.
                // Only emitted when the corresponding sizing is FIXED or FILL (not HUG). Value is always "FIXED".
                if map.contains_key("layoutMode") {
                    let lm = map.get("layoutMode").and_then(|v| v.as_str()).unwrap_or("").to_string();
                    let lsh = map.get("layoutSizingHorizontal").and_then(|v| v.as_str()).unwrap_or("HUG").to_string();
                    let lsv = map.get("layoutSizingVertical").and_then(|v| v.as_str()).unwrap_or("HUG").to_string();
                    let (primary_sizing, counter_sizing) = match lm.as_str() {
                        "HORIZONTAL" => (lsh.clone(), lsv.clone()),
                        "VERTICAL" => (lsv.clone(), lsh.clone()),
                        _ => ("HUG".to_string(), "HUG".to_string()),
                    };
                    let need_pasm = primary_sizing != "HUG" && !map.contains_key("primaryAxisSizingMode");
                    let need_casm = counter_sizing != "HUG" && !map.contains_key("counterAxisSizingMode");
                    if need_pasm { map.insert("primaryAxisSizingMode".to_string(), json!("FIXED")); }
                    if need_casm { map.insert("counterAxisSizingMode".to_string(), json!("FIXED")); }
                }

                // layoutSizingHorizontal / layoutSizingVertical for auto-layout CHILDREN
                // that don't have explicit sizing from stackPrimarySizing/CounterSizing.
                if parent_has_layout_mode && !map.contains_key("layoutMode") {
                    let layout_grow = map.get("layoutGrow").and_then(|v| v.as_f64()).unwrap_or(0.0);
                    let layout_align = map.get("layoutAlign").and_then(|v| v.as_str()).unwrap_or("INHERIT");
                    let (primary_is_h, _counter_is_h) = match parent_layout_mode {
                        "HORIZONTAL" => (true, false),
                        "VERTICAL" => (false, true),
                        _ => (true, false),
                    };
                    let primary_sizing = if layout_grow > 0.0 { "FILL" } else { "FIXED" };
                    let counter_sizing = if layout_align == "STRETCH" { "FILL" } else { "FIXED" };
                    if primary_is_h {
                        if !map.contains_key("layoutSizingHorizontal") {
                            map.insert("layoutSizingHorizontal".to_string(), json!(primary_sizing));
                        }
                        if !map.contains_key("layoutSizingVertical") {
                            map.insert("layoutSizingVertical".to_string(), json!(counter_sizing));
                        }
                    } else {
                        if !map.contains_key("layoutSizingVertical") {
                            map.insert("layoutSizingVertical".to_string(), json!(primary_sizing));
                        }
                        if !map.contains_key("layoutSizingHorizontal") {
                            map.insert("layoutSizingHorizontal".to_string(), json!(counter_sizing));
                        }
                    }
                }

                // backgroundColor: official API emits it for frame-like nodes even when fills=[].
                let frame_like = ["FRAME", "COMPONENT", "INSTANCE", "COMPONENT_SET"];
                if frame_like.contains(&node_type.as_str()) && !map.contains_key("backgroundColor") {
                    map.insert("backgroundColor".to_string(), json!({"r": 0.0, "g": 0.0, "b": 0.0, "a": 0.0}));
                }

                // For INSTANCE nodes with layout overrides, propagate counterAxisAlignItems and
                // primaryAxisAlignItems to their immediate compound child frame.
                // Figma's REST API emits these on both the INSTANCE and its component root frame,
                // but the Kiwi binary only stores them on the INSTANCE (as overrides). The compound
                // child is constructed from the component template which lacks these fields.
                if node_type == "INSTANCE" {
                    let cai = map.get("counterAxisAlignItems").cloned();
                    let pai = map.get("primaryAxisAlignItems").cloned();
                    if cai.is_some() || pai.is_some() {
                        if let Some(JsonValue::Array(arr)) = map.get_mut("children") {
                            for child in arr.iter_mut() {
                                if let JsonValue::Object(child_map) = child {
                                    let child_id = child_map.get("id")
                                        .and_then(|v| v.as_str()).unwrap_or("").to_string();
                                    if child_id.contains(';') && child_map.contains_key("layoutMode") {
                                        if let Some(ref v) = cai {
                                            child_map.entry("counterAxisAlignItems".to_string())
                                                .or_insert_with(|| v.clone());
                                        }
                                        if let Some(ref v) = pai {
                                            child_map.entry("primaryAxisAlignItems".to_string())
                                                .or_insert_with(|| v.clone());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let this_has_layout_mode = map.contains_key("layoutMode");
            let this_layout_mode = map.get("layoutMode").and_then(|v| v.as_str()).unwrap_or("").to_string();

            // Recurse into non-children fields without layout context.
            let keys: Vec<String> = map.keys().filter(|k| k.as_str() != "children").cloned().collect();
            for key in keys {
                if let Some(val) = map.get_mut(&key) {
                    inject_recursive(val, false, "")?;
                }
            }

            // Recurse into children with parent layout context.
            if let Some(children) = map.get_mut("children") {
                if let JsonValue::Array(arr) = children {
                    for child in arr.iter_mut() {
                        inject_recursive(child, this_has_layout_mode, &this_layout_mode)?;
                    }
                }
            }
        }
        JsonValue::Array(arr) => {
            for val in arr.iter_mut() {
                inject_recursive(val, false, "")?;
            }
        }
        _ => {}
    }
    Ok(())
}
