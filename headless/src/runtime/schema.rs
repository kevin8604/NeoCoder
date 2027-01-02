//! Fail closed on unsupported JSON Schema keywords instead of silently ignoring constraints.
use serde_json::Value;

pub fn check(s: &Value) -> Result<(), String> {
    let obj = s.as_object().ok_or("Expected a schema object")?;
    for (key, v) in obj {
        match key.as_str() {
            "$schema" | "description" | "title" if v.is_string() => (),
            "type"
                if matches!(
                    v.as_str(),
                    Some("object" | "array" | "string" | "integer" | "number" | "boolean" | "null")
                ) => {}
            "properties" if v.is_object() => {
                for field in v.as_object().unwrap().values() {
                    check(field)?
                }
            }
            "items" => check(v)?,
            "required" if v.as_array().is_some_and(|a| a.iter().all(Value::is_string)) => (),
            "enum" if v.as_array().is_some_and(|a| !a.is_empty()) => (),
            "additionalProperties" if v.is_boolean() => (),
            "const" => (),
            _ => return Err(format!("Unsupported or invalid schema keyword {key}")),
        }
    }
    Ok(())
}

pub fn validate(schema: &Value, v: &Value) -> bool {
    let typed = match schema["type"].as_str() {
        Some("object") => v.is_object(),
        Some("array") => v.is_array(),
        Some("string") => v.is_string(),
        Some("number") => v.is_number(),
        Some("integer") => v.is_i64() || v.is_u64(),
        Some("boolean") => v.is_boolean(),
        Some("null") => v.is_null(),
        _ => true,
    };
    if !typed
        || schema.get("const").is_some_and(|c| c != v)
        || schema["enum"].as_array().is_some_and(|a| !a.contains(v))
    {
        return false;
    }
    if let Some(map) = v.as_object() {
        for field in schema["required"].as_array().into_iter().flatten() {
            if !map.contains_key(field.as_str().unwrap()) {
                return false;
            }
        }
        for (key, val) in map {
            match schema["properties"].get(key) {
                Some(s) if !validate(s, val) => return false,
                None if schema["additionalProperties"] == false => return false,
                _ => (),
            }
        }
    }
    if let (Some(items), Some(s)) = (v.as_array(), schema.get("items")) {
        return items.iter().all(|val| validate(s, val));
    }
    true
}
