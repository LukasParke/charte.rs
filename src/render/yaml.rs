use serde_json::Value;

/// Renders a JSON value as deterministic block-style YAML.
///
/// Key order follows the value's own ordering (`serde_json` maps are sorted),
/// indentation is two spaces, strings are quoted only when required, and empty
/// containers render as `{}` / `[]`.
pub fn to_yaml_string(value: &Value) -> String {
    let mut out = String::new();
    emit_node(value, 0, &mut out);
    out
}

fn emit_node(value: &Value, indent: usize, out: &mut String) {
    let pad = "  ".repeat(indent);
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                out.push_str(&pad);
                out.push_str(&quote_if_needed(key));
                out.push(':');
                emit_child(child, indent, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                out.push_str(&pad);
                out.push('-');
                match item {
                    Value::Object(map) if !map.is_empty() => {
                        let inner_pad = "  ".repeat(indent + 1);
                        for (index, (key, child)) in map.iter().enumerate() {
                            if index == 0 {
                                out.push(' ');
                            } else {
                                out.push_str(&inner_pad);
                            }
                            out.push_str(&quote_if_needed(key));
                            out.push(':');
                            emit_child(child, indent + 1, out);
                        }
                    }
                    Value::Array(_) | Value::Object(_) => {
                        out.push('\n');
                        emit_node(item, indent + 1, out);
                    }
                    scalar => {
                        out.push(' ');
                        emit_scalar(scalar, out);
                        out.push('\n');
                    }
                }
            }
        }
        scalar => {
            emit_scalar(scalar, out);
            out.push('\n');
        }
    }
}

/// Emits the value following a `key:` (or `-`) marker: nested collections go
/// on their own indented lines, everything else stays inline.
fn emit_child(child: &Value, indent: usize, out: &mut String) {
    match child {
        Value::Object(map) if !map.is_empty() => {
            out.push('\n');
            emit_node(child, indent + 1, out);
        }
        Value::Array(items) if !items.is_empty() => {
            out.push('\n');
            emit_node(child, indent + 1, out);
        }
        other => {
            out.push(' ');
            emit_scalar(other, out);
            out.push('\n');
        }
    }
}

fn emit_scalar(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(number) => out.push_str(&number.to_string()),
        Value::String(text) => out.push_str(&quote_if_needed(text)),
        Value::Object(map) if map.is_empty() => out.push_str("{}"),
        Value::Array(items) if items.is_empty() => out.push_str("[]"),
        _ => {}
    }
}

/// Quotes a scalar whenever a plain scalar could change its meaning: empty
/// strings, structural characters, leading/trailing whitespace, and anything
/// that would otherwise parse as bool, null, or number.
fn quote_if_needed(text: &str) -> String {
    if !needs_quotes(text) {
        return text.to_string();
    }

    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for character in text.chars() {
        match character {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            control if (control as u32) < 0x20 => {
                quoted.push_str(&format!("\\u{:04x}", control as u32));
            }
            other => quoted.push(other),
        }
    }
    quoted.push('"');
    quoted
}

fn needs_quotes(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    const STRUCTURAL: &[char] = &[
        '"', '\'', ':', '{', '}', '[', ']', ',', '&', '*', '#', '?', '|', '<', '>', '=', '!', '%',
        '@', '`',
    ];
    if text
        .chars()
        .any(|c| STRUCTURAL.contains(&c) || c == '\n' || c == '\t')
    {
        return true;
    }
    if text.starts_with(['-', ' ']) || text.ends_with(' ') {
        return true;
    }
    matches!(
        text,
        "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "~"
    ) || text.parse::<f64>().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn renders_deterministic_block_style() {
        let value = json!({
            "openapi": "3.1.0",
            "info": { "title": "Generated API", "version": "0.1.0" },
            "paths": {},
            "tags": [
                { "name": "users", "description": "User operations" },
            ],
            "count": 2,
            "enabled": true,
            "missing": null,
        });

        let first = to_yaml_string(&value);
        let second = to_yaml_string(&value);
        assert_eq!(first, second);

        let expected = "\
count: 2
enabled: true
info:
  title: Generated API
  version: 0.1.0
missing: null
openapi: 3.1.0
paths: {}
tags:
  - description: User operations
    name: users
";
        assert_eq!(first, expected);
    }

    #[test]
    fn quotes_ambiguous_strings() {
        let value = json!({
            "a_number": "200",
            "a_bool": "true",
            "with_colon": "key: value",
            "empty": "",
            "leading_dash": "-not-a-flag",
            "path": "/health",
        });
        let yaml = to_yaml_string(&value);
        assert!(yaml.contains("a_number: \"200\"\n"));
        assert!(yaml.contains("a_bool: \"true\"\n"));
        assert!(yaml.contains("with_colon: \"key: value\"\n"));
        assert!(yaml.contains("empty: \"\"\n"));
        assert!(yaml.contains("leading_dash: \"-not-a-flag\"\n"));
        assert!(yaml.contains("path: /health\n"));
    }
}
