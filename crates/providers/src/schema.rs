//! The intersection of the schema dialects supported by all three services.

use serde_json::Value;

pub fn check_portable(schema: &Value) -> Result<(), String> {
    check_node(schema, "$", 1)
}

fn node_type(node: &Value) -> Option<(&str, bool)> {
    match &node["type"] {
        Value::String(name) => Some((name, false)),
        Value::Array(types) => match types.as_slice() {
            [Value::String(name), Value::String(null)] if null == "null" => Some((name, true)),
            _ => None,
        },
        _ => None,
    }
}

fn check_node(node: &Value, path: &str, depth: u8) -> Result<(), String> {
    if depth > 8 {
        return Err(format!("{path}: nesting exceeds eight levels"));
    }
    let fields = node.as_object().ok_or_else(|| format!("{path}: expected a schema object"))?;
    let (kind, nullable) = node_type(node).ok_or_else(|| format!("{path}: missing or invalid type"))?;
    if depth == 1 && (kind != "object" || nullable) {
        return Err(format!("{path}: root must be an object"));
    }
    let allowed: &[&str] = match kind {
        "object" => &["properties", "required", "additionalProperties"],
        "array" => &["items"],
        "string" => &["enum"],
        "integer" | "number" | "boolean" => &[],
        _ => return Err(format!("{path}: unsupported type")),
    };
    for key in fields.keys() {
        if !matches!(key.as_str(), "type" | "description") && !allowed.contains(&key.as_str()) {
            return Err(format!("{path}.{key}: unsupported keyword"));
        }
    }
    if node.get("description").is_some_and(|v| !v.is_string()) {
        return Err(format!("{path}.description: expected a string"));
    }
    match kind {
        "object" => {
            let properties = node["properties"].as_object().filter(|p| !p.is_empty()).ok_or_else(|| format!("{path}: expected nonempty properties"))?;
            if node["additionalProperties"] != false {
                return Err(format!("{path}: missing \"additionalProperties\": false"));
            }
            let required = node["required"].as_array().ok_or_else(|| format!("{path}: missing required array"))?;
            if required.len() != properties.len() || !properties.keys().all(|name| required.iter().any(|v| v.as_str() == Some(name))) {
                return Err(format!("{path}.required: must list every property exactly once"));
            }
            for (name, child) in properties {
                check_node(child, &format!("{path}.properties.{name}"), depth + 1)?;
            }
        }
        "array" => {
            let items = node.get("items").ok_or_else(|| format!("{path}: missing items"))?;
            check_node(items, &format!("{path}.items"), depth + 1)?;
        }
        "string" => {
            if let Some(values) = node.get("enum")
                && !values.as_array().is_some_and(|a| !a.is_empty() && a.iter().all(|v| v.is_string() || (nullable && v.is_null())))
            {
                return Err(format!("{path}.enum: expected a nonempty array of allowed strings"));
            }
        }
        _ => {}
    }
    Ok(())
}

pub fn validate(schema: &Value, value: &Value) -> Result<(), String> {
    check_portable(schema)?;
    validate_node(schema, value, "$")
}

// Diagnostics may reach logs. Only schema paths, never values or unexpected property names,
// are safe to include.
fn validate_node(schema: &Value, value: &Value, path: &str) -> Result<(), String> {
    let (kind, nullable) = node_type(schema).ok_or_else(|| format!("{path}: invalid type"))?;
    let matches = match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_f64().is_some_and(|n| n.fract() == 0.0),
        "boolean" => value.is_boolean(),
        _ => false,
    };
    if !(matches || (nullable && value.is_null())) {
        return Err(format!("{path}: expected {kind}"));
    }
    if let Some(values) = schema["enum"].as_array()
        && !values.contains(value)
    {
        return Err(format!("{path}: value outside enum"));
    }
    if let (Some(properties), Some(object)) = (schema["properties"].as_object(), value.as_object()) {
        for (name, child) in properties {
            let entry = object.get(name).ok_or_else(|| format!("{path}.{name}: missing property"))?;
            validate_node(child, entry, &format!("{path}.{name}"))?;
        }
        if object.len() != properties.len() {
            return Err(format!("{path}: unexpected property"));
        }
    }
    if let Some(array) = value.as_array() {
        for (index, item) in array.iter().enumerate() {
            validate_node(&schema["items"], item, &format!("{path}[{index}]"))?;
        }
    }
    Ok(())
}

pub(crate) fn extract(schema: &Value, text: &str) -> Result<Value, String> {
    let text = text.trim();
    let parse = |s: &str| serde_json::from_str::<Value>(s.trim()).ok();
    let value = parse(text)
        .or_else(|| {
            let fenced = text.strip_prefix("```")?.strip_suffix("```")?;
            parse(fenced.strip_prefix("json").unwrap_or(fenced))
        })
        .or_else(|| parse(text.get(text.find('{')?..=text.rfind('}')?)?))
        .ok_or_else(|| "No valid JSON object in response".to_string())?;
    validate_node(schema, &value, "$")?;
    Ok(value)
}
