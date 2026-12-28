//! `bimcraft write`: puts `annotations[].write_parameters` of IR elements into BIMCraft element parameters (ARC-212).

use crate::bimcraft::{
    is_bimcraft_param_category, is_roundtrip_meta_param, ROUNDTRIP_PARAM_CATEGORIES,
};
use bimmux_ir::annotations::element_annotations;
use serde_json::{json, Map, Value};

/// BIMCraft category whose parameters hold the values of an IR element of this kind, if it has any.
fn param_category(ir_kind: &str) -> Option<&str> {
    let cat = match ir_kind {
        "cable_tray" => "cabletray",
        "family_instance" | "mep_equipment" => "component",
        "opening" => "door",
        other => other,
    };
    (is_bimcraft_param_category(cat) && ROUNDTRIP_PARAM_CATEGORIES.contains(&cat)).then_some(cat)
}

/// Merges `annotations[].write_parameters` over `parameters` of every element, in the order Revit's `apply` uses: a later
/// annotation wins. Elements of kinds without parameters in BIMCraft stay unchanged.
///
/// Returns one info diagnostic when something of the annotations has no place in a `.bimc` file.
pub fn apply_write_parameters(ir: &mut Value) -> Option<Value> {
    let (mut colors, mut messages, mut params, mut malformed, mut affected) = (0usize, 0, 0, 0, 0);
    for el in ir
        .get_mut("elements")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        let has_params = el
            .get("kind")
            .and_then(Value::as_str)
            .and_then(param_category)
            .is_some();
        let before = colors + messages + params + malformed;
        let mut values = Map::new();
        for ann in element_annotations(el) {
            let Ok(ann) = ann else {
                malformed += 1;
                continue;
            };
            colors += usize::from(ann.color_rgb.is_some());
            messages += usize::from(ann.message.is_some_and(|m| !m.trim().is_empty()));
            for (name, value) in ann.write_parameters.unwrap_or_default() {
                let scalar = value.is_string() || value.is_number() || value.is_boolean();
                if has_params && scalar && !is_roundtrip_meta_param(&name) {
                    values.insert(name, value);
                } else {
                    params += 1;
                }
            }
        }
        affected += usize::from(colors + messages + params + malformed > before);

        if values.is_empty() {
            continue;
        }
        let Some(obj) = el.as_object_mut() else { continue };
        match obj.get_mut("parameters").and_then(Value::as_object_mut) {
            Some(existing) => existing.extend(values),
            None => {
                obj.insert("parameters".to_string(), Value::Object(values));
            }
        }
    }

    (affected > 0).then(|| {
        json!({
            "filter": "bimmux-bimcraft",
            "level": "info",
            "code": "BIMCRAFT_ANNOTATIONS_DROPPED",
            "message": format!(
                "A .bimc file keeps only parameter values of annotations. Not written from {affected} element(s): {colors} color(s), {messages} message(s), {params} parameter value(s) that BIMCraft cannot hold, {malformed} malformed annotation(s)."
            ),
            "metrics": {
                "elements": affected,
                "colors": colors,
                "messages": messages,
                "write_parameters": params,
                "malformed": malformed
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bimcraft::convert_ir_to_bimc_project_with_diagnostics;

    fn sample() -> Value {
        json!({
            "schema_version": "0.3", "units": "mm", "source": { "id": "t" },
            "elements": [
                {
                    "sync_key": "level/L1", "kind": "level", "name": "L1", "elevation": 0.0,
                    "annotations": [{ "filter": "f", "domain": "custom", "status": "ok", "write_parameters": { "Note": "x" } }]
                },
                {
                    "sync_key": "wall/W1", "kind": "wall", "level": "L1", "height": 3000.0,
                    "curve": { "type": "line", "start": [0, 0, 0], "end": [4000, 0, 0] },
                    "parameters": { "Status": "new", "Zone": "A" },
                    "annotations": [
                        { "filter": "f", "domain": "structural", "status": "warn", "message": "Thin",
                          "color_rgb": [245, 158, 11], "write_parameters": { "Status": "warn", "Ratio": 0.9 } },
                        { "filter": "g", "domain": "structural", "status": "fail",
                          "write_parameters": { "Status": "fail", "bimmux_sync_key": "hijack", "Empty": null } }
                    ]
                },
                {
                    "sync_key": "room/R1", "kind": "room", "level": "L1", "name": "Hall", "location": [2000, 1000, 0],
                    "annotations": [{ "filter": "f", "domain": "agr", "status": "ok", "write_parameters": { "Checked": true } }]
                }
            ]
        })
    }

    fn params<'a>(project: &'a Value, category: &str) -> &'a Value {
        let elems = project["elements"].as_object().unwrap();
        &elems.values().find(|e| e["category"] == category).unwrap()["params"]
    }

    #[test]
    fn write_parameters_reach_bimcraft_params_and_the_last_annotation_wins() {
        let mut ir = sample();
        let diag = apply_write_parameters(&mut ir).expect("dropped color, message and values");
        assert_eq!(diag["level"], "info");
        assert_eq!(
            diag["metrics"],
            json!({ "elements": 2, "colors": 1, "messages": 1, "write_parameters": 3, "malformed": 0 })
        );

        let res = convert_ir_to_bimc_project_with_diagnostics(&ir, None, None).unwrap();
        let wall = params(&res.project, "wall");
        assert_eq!(wall["Status"], "fail");
        assert_eq!(wall["Ratio"], 0.9);
        assert_eq!(wall["Zone"], "A");
        assert_eq!(wall["bimmux_sync_key"], "wall/W1");
        assert_eq!(params(&res.project, "room")["Checked"], true);
        assert!(params(&res.project, "level").is_null());
        // The new parameters are registered for the categories that use them.
        assert_eq!(res.project["parameters"]["Ratio"]["kind"], "number");
        assert_eq!(res.project["parameters"]["Checked"]["categories"], json!(["room"]));
    }

    #[test]
    fn nothing_to_report_when_every_annotation_value_is_written() {
        let mut ir = json!({ "elements": [
            { "kind": "wall", "annotations": [{ "status": "ok", "write_parameters": { "A": 1 } }] },
            { "kind": "wall" }
        ]});
        assert!(apply_write_parameters(&mut ir).is_none());
        assert_eq!(ir["elements"][0]["parameters"], json!({ "A": 1 }));
        assert!(ir["elements"][1].get("parameters").is_none());
    }

    #[test]
    fn elements_map_to_categories_with_parameters_only() {
        assert_eq!(param_category("cable_tray"), Some("cabletray"));
        assert_eq!(param_category("mep_equipment"), Some("component"));
        for kind in ["level", "grid", "area", "property_line", "direct_shape", "project"] {
            assert_eq!(param_category(kind), None, "{kind}");
        }
    }
}
