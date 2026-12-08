use serde_json::{Value, json};
use std::collections::BTreeSet;
use zeta_client::{op_from_call, op_sections, op_tools, system_prompt};
use zeta_core::ops::{OpError, schema};

const MD: &str = include_str!("../../../OPERATING.md");

fn names(s: &Value) -> Vec<String> {
    s["op"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["properties"]["op"]["const"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn every_op_has_a_section_in_committed_operating_guide() {
    let s = schema();
    let sections = op_sections(MD);
    for n in names(&s) {
        assert!(sections.contains_key(&n), "missing section {n}");
    }
}

#[test]
fn tool_count_matches_op_variants() {
    let s = schema();
    assert_eq!(
        op_tools(&s, MD).len(),
        s["op"]["oneOf"].as_array().unwrap().len()
    );
}

#[test]
fn tools_are_strict_and_ref_free() {
    for t in op_tools(&schema(), MD) {
        let sc = &t.input_schema;
        assert_eq!(sc["additionalProperties"], json!(false), "{}", t.name);
        let props: BTreeSet<&str> = sc["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let req: BTreeSet<&str> = sc["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(props, req, "{}", t.name);
        assert!(!props.contains("op"));
        assert!(!serde_json::to_string(sc).unwrap().contains("$ref"));
    }
}

/// Paths of bare `true`/`false` used as a sub-schema, outside `additionalProperties`.
/// Some endpoints turn tool schemas into a grammar and refuse a whole request
/// with "Unrecognized schema: true" when any tool carries one.
fn bool_subschemas(v: &Value, path: &str, out: &mut Vec<String>) {
    let Some(o) = v.as_object() else {
        if v.is_boolean() {
            out.push(path.to_string());
        }
        return;
    };
    for (k, x) in o {
        let p = format!("{path}/{k}");
        match k.as_str() {
            "items" | "not" | "if" | "then" | "else" | "contains" | "propertyNames" => {
                bool_subschemas(x, &p, out)
            }
            "properties" | "$defs" | "patternProperties" => {
                for (n, y) in x.as_object().into_iter().flatten() {
                    bool_subschemas(y, &format!("{p}/{n}"), out);
                }
            }
            "oneOf" | "anyOf" | "allOf" | "prefixItems" => {
                for (i, y) in x.as_array().into_iter().flatten().enumerate() {
                    bool_subschemas(y, &format!("{p}/{i}"), out);
                }
            }
            "additionalProperties" if !x.is_boolean() => bool_subschemas(x, &p, out),
            _ => {}
        }
    }
}

#[test]
fn tools_carry_no_bare_boolean_subschema() {
    for t in op_tools(&schema(), MD) {
        let mut hits = Vec::new();
        bool_subschemas(&t.input_schema, "", &mut hits);
        assert!(hits.is_empty(), "{}: {hits:?}", t.name);
    }
}

#[test]
fn a_bare_true_subschema_becomes_an_empty_schema() {
    let s = json!({"op": {"$defs": {}, "oneOf": [{
        "type": "object",
        "properties": {
            "op": {"const": "x"},
            "any": true,
            "list": {"type": "array", "items": true},
            "either": {"anyOf": [true, {"type": "string"}]},
            "flag": {"type": "boolean", "const": true, "default": true},
            "map": {"type": "object", "additionalProperties": true}
        },
        "required": ["op", "any", "list", "either", "flag", "map"],
        "additionalProperties": false
    }]}});
    let t = &op_tools(&s, "")[0];
    let p = &t.input_schema["properties"];
    assert_eq!(p["any"], json!({}));
    assert_eq!(p["list"]["items"], json!({}));
    assert_eq!(p["either"]["anyOf"][0], json!({}));
    assert_eq!(
        p["flag"],
        json!({"type": "boolean", "const": true, "default": true})
    );
    assert_eq!(p["map"]["additionalProperties"], json!(true));
    assert_eq!(t.input_schema["additionalProperties"], json!(false));
}

#[test]
fn source_ensure_tool_shape() {
    let tools = op_tools(&schema(), MD);
    let t = tools.iter().find(|t| t.name == "source_ensure").unwrap();
    let props: BTreeSet<&str> = t.input_schema["properties"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        props,
        BTreeSet::from(["source", "center_hz", "bandwidth_hz", "replace", "widen"])
    );
    assert_eq!(t.input_schema["properties"]["center_hz"]["type"], "integer");
    assert!(t.description.contains("Check a band"));
    assert!(t.description.contains("JSON: `{\"op\":\"source_ensure\""));
    assert!(!t.description.contains("CLI: "));
}

#[test]
fn job_retune_tool_shape() {
    let t = op_tools(&schema(), MD)
        .into_iter()
        .find(|t| t.name == "job_retune")
        .unwrap();
    let required: BTreeSet<&str> = t.input_schema["required"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert_eq!(
        required,
        BTreeSet::from(["bandwidth_hz", "bin_hz", "center_hz", "job", "replace"])
    );
    assert_eq!(t.input_schema["properties"]["replace"]["type"], "array");
    assert_eq!(
        t.input_schema["properties"]["bin_hz"]["type"],
        json!(["integer", "null"])
    );
    assert!(t.description.contains("under the same id"));
}

#[test]
fn job_start_kind_is_inlined_enum() {
    let tools = op_tools(&schema(), MD);
    let t = tools.iter().find(|t| t.name == "job_start").unwrap();
    let e = t.input_schema["properties"]["kind"]["enum"]
        .as_array()
        .unwrap();
    assert!(e.contains(&json!("passthrough")));
}

#[test]
fn system_prompt_keeps_rules_errors_and_field_craft_only() {
    let p = system_prompt(MD);
    assert!(p.contains("# ZetaSDR agent guide"));
    assert!(p.contains("## Rules"));
    assert!(p.contains("Call operations, do not explain."));
    // The errors section rides with the rules: what to do on each refusal.
    assert!(p.contains("## Errors"));
    assert!(p.contains("- `conflict`: "));
    assert!(p.contains("## Field craft"));
    assert!(!p.contains("## Operations"));
    assert!(!p.contains("## Running the node"));
    assert!(!p.contains("### source_ensure"));
    assert!(p.ends_with("\n") && !p.ends_with("\n\n"));
}

#[test]
fn op_from_call_cases() {
    let tools = op_tools(&schema(), MD);
    let v = op_from_call(
        "source_ensure",
        json!({"source":"tone","center_hz":1,"bandwidth_hz":1}),
        &tools,
    )
    .unwrap();
    assert_eq!(v["op"], "source_ensure");
    assert_eq!(v["source"], "tone");
    match op_from_call("tune", json!({}), &tools) {
        Err(OpError::Unknown {
            field,
            value,
            known,
        }) => {
            assert_eq!(field, "tool");
            assert_eq!(value, "tune");
            assert!(known.contains(&"source_ensure".to_string()));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        op_from_call("job_list", json!("x"), &tools),
        Err(OpError::Other { .. })
    ));
}
