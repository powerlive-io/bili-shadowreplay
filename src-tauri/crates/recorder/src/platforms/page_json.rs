use serde_json::{Map, Value};

pub(super) enum SlashFallback {
    UnicodeOnly,
    UnicodeAndEscaped,
}

pub(super) fn decode_json_string(raw: &str, fallback: SlashFallback) -> Option<String> {
    if let Ok(decoded) = serde_json::from_str::<String>(&format!("\"{raw}\"")) {
        return Some(decoded);
    }

    let mut decoded = raw.replace(r"\u002F", "/");
    if matches!(fallback, SlashFallback::UnicodeAndEscaped) {
        // The first replacement can itself produce `\/` from `\\u002F`.
        decoded = decoded.replace(r"\/", "/");
    }
    let decoded = decoded.replace(r"\u0026", "&").replace(r"\u003D", "=");
    (decoded != raw).then_some(decoded)
}

pub(super) fn get_string_field(map: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| match map.get(*key)? {
        Value::String(value) if !value.is_empty() => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_uses_first_nonempty_string_or_number_in_key_order() {
        let data = serde_json::json!({"empty": "", "flag": true, "id": 0, "name": " "});
        let map = data.as_object().unwrap();
        let keys = ["missing", "empty", "flag", "id", "name"];
        assert_eq!(get_string_field(map, &keys).as_deref(), Some("0"));
        assert_eq!(get_string_field(map, &["name", "id"]).as_deref(), Some(" "));
        assert_eq!(get_string_field(map, &["empty", "flag"]), None);
    }
}
