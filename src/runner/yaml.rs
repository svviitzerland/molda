//! YAML the way Ansible reads it, which is YAML 1.1. There `yes` is true,
//! `0644` is a number in base eight, and `12:30` is a number too. Reading it
//! any other way would quietly change what a playbook says.

use super::jinja::Bad;
use saphyr::{ScalarStyle, Yaml, YamlLoader};
use saphyr_parser::Parser;
use serde_json::{Map, Number, Value};

/// Every document in the text, as plain values.
pub fn load(text: &str) -> Result<Vec<Value>, Bad> {
    let mut loader: YamlLoader<'_, Yaml<'_>> = YamlLoader::default();
    loader.early_parse(false);
    loader.allow_duplicate_keys(true);
    let wrong = |e: &dyn std::fmt::Display| Bad::Wrong(format!("this is not YAML. {e}"));
    let mut parser = Parser::new_from_str(text);
    parser.load(&mut loader, true).map_err(|e| wrong(&e))?;
    if let Some(e) = loader.error() {
        return Err(wrong(e));
    }
    loader.into_documents().iter().map(value).collect()
}

/// A file that holds one document. An empty file is nothing at all.
pub fn one(text: &str) -> Result<Value, Bad> {
    Ok(load(text)?.into_iter().next().unwrap_or(Value::Null))
}

fn value(node: &Yaml<'_>) -> Result<Value, Bad> {
    Ok(match node {
        Yaml::Representation(text, style, tag) => {
            let tag = tag.as_ref().map(|t| format!("{}{}", t.handle, t.suffix));
            match tag.as_deref() {
                None => {}
                Some(t) if t.ends_with(":str") || t == "!!str" || t == "!" => {
                    return Ok(Value::String(text.to_string()));
                }
                Some("!vault") => {
                    return super::vault::value(text).map(Value::String);
                }
                Some(t) => {
                    return Err(Bad::Unsupported(format!(
                        "the YAML tag `{t}` is not read (yet)"
                    )));
                }
            }
            if *style == ScalarStyle::Plain {
                plain(text)
            } else {
                Value::String(text.to_string())
            }
        }
        Yaml::Sequence(list) => Value::Array(list.iter().map(value).collect::<Result<_, _>>()?),
        Yaml::Mapping(map) => {
            let mut out = Map::new();
            let mut merged = Map::new();
            for (key, inner) in map {
                let key = match key {
                    // A key keeps its spelling, so `on:` stays `on`.
                    Yaml::Representation(text, ..) => text.to_string(),
                    _ => {
                        return Err(Bad::Unsupported(
                            "a key that is not plain text is not read (yet)".into(),
                        ));
                    }
                };
                let inner = value(inner)?;
                if key == "<<" {
                    let from = match inner {
                        Value::Array(list) => list,
                        other => vec![other],
                    };
                    for map in from {
                        let Value::Object(map) = map else {
                            return Err(Bad::Wrong("`<<` was given something odd".into()));
                        };
                        for (k, v) in map {
                            merged.entry(k).or_insert(v);
                        }
                    }
                } else {
                    out.insert(key, inner);
                }
            }
            for (k, v) in merged {
                out.entry(k).or_insert(v);
            }
            Value::Object(out)
        }
        Yaml::Tagged(tag, inner) => {
            let tag = format!("{}{}", tag.handle, tag.suffix);
            if tag.ends_with(":map") || tag.ends_with(":seq") || tag == "!!map" || tag == "!!seq" {
                return value(inner);
            }
            return Err(Bad::Unsupported(format!(
                "the YAML tag `{tag}` is not read (yet)"
            )));
        }
        _ => return Err(Bad::Wrong("this YAML could not be made sense of".into())),
    })
}

/// What an unquoted word means.
fn plain(text: &str) -> Value {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "yes" | "Yes" | "YES" | "true" | "True" | "TRUE" | "on" | "On" | "ON" => {
            return Value::Bool(true);
        }
        "no" | "No" | "NO" | "false" | "False" | "FALSE" | "off" | "Off" | "OFF" => {
            return Value::Bool(false);
        }
        _ => {}
    }
    if let Some(n) = whole(text) {
        return Value::Number(n.into());
    }
    if let Some(n) = fraction(text) {
        return Value::Number(n);
    }
    Value::String(text.to_string())
}

fn whole(text: &str) -> Option<i64> {
    let (sign, rest) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    if !rest.as_bytes().first()?.is_ascii_digit() {
        return None;
    }
    let bare = rest.replace('_', "");
    let n = if let Some(hex) = bare.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok()?
    } else if let Some(bits) = bare.strip_prefix("0b") {
        i64::from_str_radix(bits, 2).ok()?
    } else if bare == "0" {
        0
    } else if let Some(eight) = bare.strip_prefix('0') {
        // `0644` is base eight. `0899` is not a number at all, so it is text.
        i64::from_str_radix(eight, 8).ok()?
    } else if bare.contains(':') {
        let mut total = 0i64;
        for (i, part) in bare.split(':').enumerate() {
            let n: i64 = part.parse().ok()?;
            if i > 0 && (part.len() > 2 || n > 59) {
                return None;
            }
            total = total.checked_mul(60)?.checked_add(n)?;
        }
        total
    } else {
        if !bare.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        bare.parse().ok()?
    };
    Some(sign * n)
}

fn fraction(text: &str) -> Option<Number> {
    let rest = text.trim_start_matches(['-', '+']);
    let first = *rest.as_bytes().first()?;
    // YAML 1.1 wants a dot, so `1e3` is text there.
    if !(first.is_ascii_digit() || first == b'.') || rest.matches('.').count() != 1 || rest == "." {
        return None;
    }
    let ok = rest
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'e' | b'E' | b'+' | b'-'));
    if !ok {
        return None;
    }
    // It also wants a sign after the `e`.
    if let Some(at) = rest.find(['e', 'E']) {
        if !matches!(rest.as_bytes().get(at + 1), Some(b'+' | b'-')) {
            return None;
        }
    }
    Number::from_f64(text.replace('_', "").parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_it_the_way_ansible_does() {
        let got = one("a: yes\nb: 0644\nc: \"0644\"\nd: off\ne: 1.10\nf: 1.2.3\ng: 'no'\nh:\ni: 80:80\nj: 0899\non: x\n").expect("yaml");
        assert_eq!(
            got,
            json!({"a": true, "b": 420, "c": "0644", "d": false, "e": 1.1, "f": "1.2.3",
                   "g": "no", "h": null, "i": "80:80", "j": "0899", "on": "x"})
        );
        assert_eq!(one("a: 22:22").expect("yaml"), json!({"a": 1342}));
    }

    #[test]
    fn merges_and_repeats() {
        let got = one("base: &b {x: 1, y: 2}\nmine:\n  <<: *b\n  y: 3\n").expect("yaml");
        assert_eq!(got["mine"], json!({"y": 3, "x": 1}));
    }

    #[test]
    fn a_vault_is_not_opened_by_guessing() {
        let got = one("a: !vault |\n  $ANSIBLE_VAULT;1.1;AES256\n  6162\n");
        assert!(matches!(got, Err(Bad::Wrong(_))));
    }
}
