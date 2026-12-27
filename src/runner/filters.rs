//! The filters, tests and functions playbooks use. Each one checks that it was
//! given nothing it does not know, so an option can never be ignored quietly.

use super::jinja::{
    Args, Bad, Eval, Names, OMIT, V, is_later, order, repr, same, text, truthy, unsupported, walk,
    whole, within, wrong,
};
use super::{sha, shell, yaml};
use fancy_regex::Regex;
use minijinja::machinery::ast::BinOpKind;
use serde_json::{Map, Number, Value, json};
use std::cmp::Ordering;

fn s(text: impl Into<String>) -> Value {
    Value::String(text.into())
}

fn float(n: f64) -> Value {
    Number::from_f64(n).map_or(Value::Null, Value::Number)
}

fn sorted(list: &mut [Value], key: impl Fn(&Value) -> Result<Value, Bad>) -> Result<(), Bad> {
    let mut bad = None;
    list.sort_by(|a, b| {
        let got = key(a).and_then(|a| key(b).and_then(|b| order(&a, &b)));
        got.unwrap_or_else(|e| {
            bad = Some(e);
            Ordering::Equal
        })
    });
    bad.map_or(Ok(()), Err)
}

/// A Python regular expression, as close as it goes.
pub fn regex(pattern: &str, ignore_case: bool, lines: bool) -> Result<Regex, Bad> {
    let mut out = String::new();
    if ignore_case {
        out.push_str("(?i)");
    }
    if lines {
        out.push_str("(?m)");
    }
    let mut chars = pattern.chars().peekable();
    let mut class = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some('Z') => out.push_str("\\z"),
                Some(next) => {
                    out.push('\\');
                    out.push(next);
                }
                None => return wrong("a pattern ends in a lone backslash"),
            },
            '[' if !class => {
                class = true;
                out.push('[');
                if chars.peek() == Some(&'^') {
                    chars.next();
                    out.push('^');
                }
                // Straight after the bracket, `]` stands for itself.
                if chars.peek() == Some(&']') {
                    chars.next();
                    out.push_str("\\]");
                }
            }
            // Python has no classes inside classes, so these are plain signs.
            '[' => out.push_str("\\["),
            '&' | '~' if class => {
                out.push('\\');
                out.push(c);
            }
            ']' if class => {
                class = false;
                out.push(']');
            }
            // Python lets `$` match before a last newline.
            '$' if !class && !lines => out.push_str("(?=\\n?\\z)"),
            c => out.push(c),
        }
    }
    Regex::new(&out).map_err(|e| {
        Bad::Unsupported(format!(
            "the pattern `{pattern}` is not one Molda can use. {e}"
        ))
    })
}

/// The lookups Molda does.
const LOOKUPS: [&str; 6] = ["env", "file", "first_found", "password", "varnames", "vars"];

/// Every piece of a text that is a template. A text without any is a bare
/// condition, as in `when`, and counts as a whole.
fn templates(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for (open, close) in [("{{", "}}"), ("{%", "%}")] {
        let mut rest = text;
        while let Some((_, more)) = rest.split_once(open) {
            let (inside, after) = more.split_once(close).unwrap_or((more, ""));
            out.push(inside);
            rest = after;
        }
    }
    if out.is_empty() {
        out.push(text);
    }
    out
}

/// The same text with whatever stands in quotes left out.
fn unquoted(text: &str) -> String {
    let (mut out, mut quote, mut skip) = (String::new(), None, false);
    for c in text.chars() {
        match quote {
            Some(_) if skip => skip = false,
            Some(_) if c == '\\' => skip = true,
            Some(q) if q == c => quote = None,
            Some(_) => continue,
            None if c == '\'' || c == '"' => quote = Some(c),
            None => {
                out.push(c);
                continue;
            }
        }
        out.push(' ');
    }
    out
}

/// Every word in the templates of a text that could be the name of a value.
pub fn names_in(text: &str) -> Vec<String> {
    templates(text)
        .iter()
        .flat_map(|t| {
            unquoted(t)
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .filter(|w| w.starts_with(|c: char| c.is_alphabetic() || c == '_'))
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A lookup, a filter or a test in a text that Molda does not do.
pub fn missing(names: &dyn Names, text: &str) -> Option<String> {
    let find = |shape: &str, text: &str| -> Vec<String> {
        let shape = regex(shape, false, false).expect("a shape of our own");
        shape
            .captures_iter(text)
            .flatten()
            .filter_map(|c| {
                c.get(1)
                    .map(|m| m.as_str().rsplit('.').next().unwrap_or("").to_string())
            })
            .collect()
    };
    // `{% raw %}` is about text that is not a template at all.
    if text.contains("raw %}") {
        return None;
    }
    let only = text.contains("{{") || text.contains("{%");
    for part in templates(text) {
        for name in find(r#"\b(?:lookup|query|q)\(\s*['"]([\w.]+)['"]"#, part) {
            if !LOOKUPS.contains(&name.as_str()) {
                return Some(format!("the lookup `{name}` is not done (yet)"));
            }
        }
        // A pipe in the text of a command is not a filter.
        if !only {
            continue;
        }
        for name in find(r"\|\s*([A-Za-z_][\w.]*)", &unquoted(part)) {
            let said = filter(
                &mut Eval::new(names),
                &name,
                V::J(Value::Null),
                Args {
                    pos: Vec::new(),
                    named: Vec::new(),
                },
            );
            if let Err(Bad::Unsupported(why)) = said {
                if why.starts_with(&format!("the filter `{name}`")) {
                    return Some(why);
                }
            }
        }
    }
    None
}

/// `\1` and `\g<name>` in a replacement, filled in from a match.
pub fn expand(with: &str, found: &fancy_regex::Captures<'_, str>) -> Result<String, Bad> {
    let mut out = String::new();
    let mut chars = with.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(d) if d.is_ascii_digit() => {
                let mut n = d.to_digit(10).unwrap_or(0) as usize;
                if let Some(e) = chars.peek().and_then(|c| c.to_digit(10)) {
                    chars.next();
                    n = n * 10 + e as usize;
                }
                if n >= found.len() {
                    return wrong(format!("the pattern has no group {n}"));
                }
                out.push_str(found.get(n).map_or("", |m| m.as_str()));
            }
            Some('g') if chars.peek() == Some(&'<') => {
                chars.next();
                let name: String = chars.by_ref().take_while(|c| *c != '>').collect();
                let got = match name.parse::<usize>() {
                    Ok(n) => found.get(n),
                    Err(_) => found.name(&name),
                };
                out.push_str(got.map_or("", |m| m.as_str()));
            }
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) if other.is_ascii_alphabetic() => {
                return wrong(format!("`\\{other}` means nothing in a replacement"));
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    Ok(out)
}

/// Every match replaced, and how many there were.
pub fn replace_all(re: &Regex, on: &str, with: &str, most: usize) -> Result<(String, usize), Bad> {
    let mut out = String::new();
    let (mut last, mut n) = (0, 0);
    for found in re.captures_iter(on) {
        let found = found.map_err(|e| Bad::Wrong(format!("the pattern gave up. {e}")))?;
        let Some(all) = found.get(0) else { continue };
        if most > 0 && n == most {
            break;
        }
        out.push_str(&on[last..all.start()]);
        out.push_str(&expand(with, &found)?);
        last = all.end();
        n += 1;
    }
    out.push_str(&on[last..]);
    Ok((out, n))
}

pub fn minus(v: &Value) -> Result<Value, Bad> {
    match v {
        Value::Number(n) => Ok(n
            .as_i64()
            .map_or_else(|| float(-n.as_f64().unwrap_or(0.0)), |n| json!(-n))),
        _ => wrong("only a number can be made negative"),
    }
}

pub fn sum(op: BinOpKind, l: &Value, r: &Value) -> Result<Value, Bad> {
    if let (BinOpKind::Add, Value::Array(a), Value::Array(b)) = (op, l, r) {
        return Ok(Value::Array(a.iter().chain(b).cloned().collect()));
    }
    if let (BinOpKind::Add, Value::String(a), Value::String(b)) = (op, l, r) {
        return Ok(s(format!("{a}{b}")));
    }
    if let (BinOpKind::Rem, Value::String(shape)) = (op, l) {
        let given = match r {
            Value::Array(list) => list.clone(),
            Value::Object(_) => Vec::new(),
            one => vec![one.clone()],
        };
        let none = Map::new();
        return percent(shape, &given, r.as_object().unwrap_or(&none)).map(s);
    }
    if let (BinOpKind::Mul, Value::String(a), Some(n)) = (op, l, r.as_i64()) {
        return Ok(s(a.repeat(n.clamp(0, 10_000) as usize)));
    }
    let (Value::Number(a), Value::Number(b)) = (l, r) else {
        return wrong(format!(
            "{} and {} cannot be worked out together",
            repr(l),
            repr(r)
        ));
    };
    if let (Some(a), Some(b)) = (a.as_i64(), b.as_i64()) {
        let whole = match op {
            BinOpKind::Add => a.checked_add(b),
            BinOpKind::Sub => a.checked_sub(b),
            BinOpKind::Mul => a.checked_mul(b),
            BinOpKind::FloorDiv | BinOpKind::Rem | BinOpKind::Div if b == 0 => {
                return wrong("something is divided by nothing");
            }
            // Python rounds down, also below zero.
            BinOpKind::FloorDiv => Some((a as f64 / b as f64).floor() as i64),
            BinOpKind::Rem => Some(a - b * (a as f64 / b as f64).floor() as i64),
            BinOpKind::Pow if b >= 0 => a.checked_pow(b as u32),
            BinOpKind::Div => return Ok(float(a as f64 / b as f64)),
            _ => return unsupported("that sum is not done (yet)"),
        };
        return whole.map_or_else(|| unsupported("a number too large"), |n| Ok(json!(n)));
    }
    let (a, b) = (a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0));
    if b == 0.0 && matches!(op, BinOpKind::Div | BinOpKind::FloorDiv | BinOpKind::Rem) {
        return wrong("something is divided by nothing");
    }
    Ok(float(match op {
        BinOpKind::Add => a + b,
        BinOpKind::Sub => a - b,
        BinOpKind::Mul => a * b,
        BinOpKind::Div => a / b,
        BinOpKind::FloorDiv => (a / b).floor(),
        BinOpKind::Rem => a - b * (a / b).floor(),
        BinOpKind::Pow => a.powf(b),
        _ => return unsupported("that sum is not done (yet)"),
    }))
}

/// JSON as Python writes it.
pub fn json_text(value: &Value, indent: Option<usize>, sort: bool) -> String {
    fn quote(text: &str, out: &mut String) {
        out.push('"');
        for c in text.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                '\u{8}' => out.push_str("\\b"),
                '\u{c}' => out.push_str("\\f"),
                c if (c as u32) < 32 || (c as u32) > 126 => {
                    let mut two = [0; 2];
                    for unit in c.encode_utf16(&mut two) {
                        out.push_str(&format!("\\u{unit:04x}"));
                    }
                }
                c => out.push(c),
            }
        }
        out.push('"');
    }
    fn write(v: &Value, indent: Option<usize>, sort: bool, deep: usize, out: &mut String) {
        let line = |out: &mut String, deep: usize| {
            if let Some(n) = indent {
                out.push('\n');
                out.push_str(&" ".repeat(n * deep));
            }
        };
        let comma = if indent.is_some() { "," } else { ", " };
        match v {
            Value::Array(list) if !list.is_empty() => {
                out.push('[');
                for (i, item) in list.iter().enumerate() {
                    if i > 0 {
                        out.push_str(comma);
                    }
                    line(out, deep + 1);
                    write(item, indent, sort, deep + 1, out);
                }
                line(out, deep);
                out.push(']');
            }
            Value::Object(map) if !map.is_empty() => {
                out.push('{');
                let mut pairs: Vec<_> = map.iter().collect();
                if sort {
                    pairs.sort_by_key(|(k, _)| k.as_str());
                }
                for (i, (key, item)) in pairs.into_iter().enumerate() {
                    if i > 0 {
                        out.push_str(comma);
                    }
                    line(out, deep + 1);
                    quote(key, out);
                    out.push_str(": ");
                    write(item, indent, sort, deep + 1, out);
                }
                line(out, deep);
                out.push('}');
            }
            Value::String(text) => quote(text, out),
            Value::Number(_) => out.push_str(&repr(v)),
            other => out.push_str(&other.to_string()),
        }
    }
    let mut out = String::new();
    write(value, indent, sort, 0, &mut out);
    out
}

fn combine(into: &mut Map<String, Value>, from: &Map<String, Value>, deep: bool) {
    for (key, value) in from {
        if let (true, Some(Value::Object(a)), Value::Object(b)) = (deep, into.get_mut(key), value) {
            combine(a, b, true);
            continue;
        }
        into.insert(key.clone(), value.clone());
    }
}

/// `a.b.c` inside a value, for `map(attribute=...)` and the like.
fn dig(e: &mut Eval<'_>, value: &Value, path: &str) -> Result<V, Bad> {
    let mut at = V::J(value.clone());
    for part in path.split('.') {
        let key = part.parse::<i64>().map_or_else(|_| s(part), |n| json!(n));
        at = e.pick(at, &key)?;
    }
    Ok(at)
}

fn unique(list: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    for item in list {
        if !out.iter().any(|v| same(v, &item)) {
            out.push(item);
        }
    }
    out
}

fn flatten(list: &[Value], deep: i64, out: &mut Vec<Value>) {
    for item in list {
        match item {
            Value::Array(inner) if deep != 0 => flatten(inner, deep - 1, out),
            Value::Null => {}
            other => out.push(other.clone()),
        }
    }
}

fn to_int(v: &Value, base: u32) -> Option<i64> {
    match v {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f.trunc() as i64)),
        Value::String(t) => {
            let t = t.trim();
            if base == 10 {
                t.parse()
                    .ok()
                    .or_else(|| t.parse::<f64>().ok().map(|f| f.trunc() as i64))
            } else {
                let t = t.trim_start_matches("0x").trim_start_matches("0o");
                i64::from_str_radix(t, base).ok()
            }
        }
        _ => None,
    }
}

/// What Ansible's `bool` makes of a value.
pub fn to_bool(v: &Value) -> bool {
    match v {
        Value::String(t) => matches!(
            t.to_ascii_lowercase().as_str(),
            "yes" | "on" | "1" | "true" | "y" | "t"
        ),
        Value::Number(n) => n.as_f64() == Some(1.0),
        other => truthy(other),
    }
}

fn unpack(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut bits, mut have) = (0u32, 0);
    for c in text
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
    {
        let n = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = bits << 6 | u32::from(n);
        have += 6;
        if have >= 8 {
            have -= 8;
            out.push((bits >> have) as u8);
        }
    }
    Some(out)
}

/// Text that came packed, as the `slurp` module gives it.
pub fn unpacked(text: &str) -> Result<String, Bad> {
    unpack(text)
        .and_then(|raw| String::from_utf8(raw).ok())
        .map_or_else(|| wrong("that is not text packed as base64"), Ok)
}

fn cased(text: &str, every: bool) -> String {
    let mut up = true;
    text.chars()
        .map(|c| {
            let out = if up {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            };
            up = every && !c.is_alphanumeric();
            out
        })
        .collect()
}

pub fn filter(e: &mut Eval<'_>, name: &str, on: V, mut a: Args) -> Result<V, Bad> {
    // These two are about whether there is a value at all.
    match name {
        "default" | "d" => {
            let other = a.take(0, "default_value").unwrap_or(V::J(s("")));
            let falsy = a.flag(1, "boolean")?;
            a.done(name)?;
            return Ok(match on {
                V::Not(_) => other,
                V::J(v) if falsy && !truthy(&V::J(v.clone()).get()?) => other,
                on => on,
            });
        }
        "mandatory" => {
            a.value(0, "msg")?;
            a.done(name)?;
            return on.get().map(V::J);
        }
        "extract" => {
            // `groups['web'] | map('extract', hostvars, 'ansible_host')`.
            let from = a
                .take(0, "container")
                .unwrap_or(V::Not("a container".into()));
            let more = a.value(1, "morekeys")?;
            a.done(name)?;
            let mut at = e.pick(from, &on.get()?)?;
            let keys = match more {
                None => Vec::new(),
                Some(Value::Array(keys)) => keys,
                Some(one) => vec![one],
            };
            for key in keys {
                at = e.pick(at, &key)?;
            }
            return Ok(at);
        }
        _ => {}
    }

    let v = on.get()?;
    let list = |v: &Value| walk(v);
    let marked = v
        .as_object()
        .is_some_and(|m| m.contains_key(super::jinja::PARTIAL));
    if (marked && !matches!(name, "bool" | "combine" | "ternary" | "type_debug"))
        || matches!(
            name,
            "string"
                | "join"
                | "to_json"
                | "to_nice_json"
                | "to_yaml"
                | "to_nice_yaml"
                | "b64encode"
                | "hash"
                | "unique"
        )
    {
        whole(&v)?;
    }
    let out = match name {
        "string" => s(text(&v)),
        "format" => {
            let mut given = Vec::new();
            for at in 0..a.pos.len() {
                given.push(a.need(at, "value")?);
            }
            let mut named = Map::new();
            for (key, v) in a.named.drain(..) {
                named.insert(key, v.get()?);
            }
            s(percent(&text(&v), &given, &named)?)
        }
        "bool" => json!(to_bool(&v)),
        "int" => {
            let other = a.value(0, "default")?.unwrap_or(json!(0));
            let base = a.value(1, "base")?.and_then(|b| b.as_u64()).unwrap_or(10);
            if !(2..=36).contains(&base) {
                return wrong("that base does not exist");
            }
            to_int(&v, base as u32).map_or(other, |n| json!(n))
        }
        "float" => {
            let other = a.value(0, "default")?.unwrap_or(json!(0.0));
            match &v {
                Value::Number(n) => float(n.as_f64().unwrap_or(0.0)),
                Value::String(t) => t.trim().parse().map_or(other, float),
                _ => other,
            }
        }
        "lower" => s(text(&v).to_lowercase()),
        "upper" => s(text(&v).to_uppercase()),
        "capitalize" => s(cased(&text(&v), false)),
        "title" => s(cased(&text(&v), true)),
        "trim" => {
            let on = text(&v);
            match a.text(0, "chars")? {
                Some(chars) => s(on.trim_matches(|c| chars.contains(c))),
                None => s(on.trim()),
            }
        }
        "length" | "count" => json!(match &v {
            Value::String(t) => t.chars().count(),
            Value::Object(map) => map.len(),
            other => list(other)?.len(),
        }),
        "replace" => {
            let (old, new) = (text(&a.need(0, "old")?), text(&a.need(1, "new")?));
            s(text(&v).replace(&old, &new))
        }
        "regex_replace" => {
            let pattern = a.text(0, "pattern")?.unwrap_or_default();
            let with = a.text(1, "replacement")?.unwrap_or_default();
            let re = regex(&pattern, a.flag(2, "ignorecase")?, a.flag(3, "multiline")?)?;
            s(replace_all(&re, &text(&v), &with, 0)?.0)
        }
        "regex_search" => {
            let pattern = text(&a.need(0, "regex")?);
            let mut groups = Vec::new();
            for at in 1..a.pos.len() {
                groups.extend(a.text(at, "")?);
            }
            let (i, m) = (a.flag(99, "ignorecase")?, a.flag(99, "multiline")?);
            let on = text(&v);
            let found = regex(&pattern, i, m)?
                .captures(on.as_str())
                .map_err(|e| Bad::Wrong(format!("the pattern gave up. {e}")))?;
            match found {
                None => Value::Null,
                Some(found) if groups.is_empty() => s(found.get(0).map_or("", |m| m.as_str())),
                Some(found) => {
                    let mut out = Vec::new();
                    for group in groups {
                        out.push(s(expand(&group, &found)?));
                    }
                    Value::Array(out)
                }
            }
        }
        "regex_findall" => {
            let re = regex(
                &text(&a.need(0, "regex")?),
                a.flag(2, "ignorecase")?,
                a.flag(1, "multiline")?,
            )?;
            let on = text(&v);
            let mut out = Vec::new();
            for found in re.captures_iter(on.as_str()) {
                let found = found.map_err(|e| Bad::Wrong(format!("the pattern gave up. {e}")))?;
                let part = |n: usize| s(found.get(n).map_or("", |m| m.as_str()));
                out.push(match found.len() {
                    1 => part(0),
                    2 => part(1),
                    n => Value::Array((1..n).map(part).collect()),
                });
            }
            Value::Array(out)
        }
        "regex_escape" => {
            let mut out = String::new();
            for c in text(&v).chars() {
                if !(c.is_alphanumeric() || c == '_' || "!\"%',/:;<=>@`".contains(c)) {
                    out.push('\\');
                }
                out.push(c);
            }
            s(out)
        }
        "split" => {
            let on = text(&v);
            match a.text(0, "sep")? {
                Some(by) if by.is_empty() => return wrong("nothing to split on"),
                Some(by) => Value::Array(on.split(by.as_str()).map(s).collect()),
                None => Value::Array(on.split_whitespace().map(s).collect()),
            }
        }
        "join" => {
            let by = a.text(0, "d")?.unwrap_or_default();
            let what = a.text(1, "attribute")?;
            let mut parts = Vec::new();
            for item in list(&v)? {
                parts.push(match &what {
                    Some(path) => text(&dig(e, &item, path)?.get()?),
                    None => text(&item),
                });
            }
            s(parts.join(&by))
        }
        "first" | "last" => {
            let all = list(&v)?;
            let one = if name == "first" {
                all.first()
            } else {
                all.last()
            };
            a.done(name)?;
            return Ok(one.map_or_else(
                || V::Not(format!("the {name} of nothing")),
                |v| V::J(v.clone()),
            ));
        }
        "list" => Value::Array(list(&v)?),
        "unique" => Value::Array(unique(list(&v)?)),
        "union" | "intersect" | "difference" | "symmetric_difference" => {
            let (x, y) = (unique(list(&v)?), unique(list(&a.need(0, "b")?)?));
            let has = |l: &[Value], v: &Value| l.iter().any(|o| same(o, v));
            Value::Array(match name {
                "union" => unique(x.into_iter().chain(y).collect()),
                "intersect" => x.into_iter().filter(|v| has(&y, v)).collect(),
                "difference" => x.into_iter().filter(|v| !has(&y, v)).collect(),
                _ => {
                    let left: Vec<Value> = x.iter().filter(|v| !has(&y, v)).cloned().collect();
                    left.into_iter()
                        .chain(y.into_iter().filter(|v| !has(&x, v)))
                        .collect()
                }
            })
        }
        "sort" => {
            let back = a.flag(0, "reverse")?;
            let exact = a.flag(1, "case_sensitive")?;
            let by = a.text(2, "attribute")?;
            let mut all = list(&v)?;
            let mut keys = Vec::new();
            for item in &all {
                let key = match &by {
                    Some(path) => dig(e, item, path)?.get()?,
                    None => item.clone(),
                };
                keys.push(match key {
                    Value::String(t) if !exact => s(t.to_lowercase()),
                    other => other,
                });
            }
            let mut pairs: Vec<Value> = keys
                .into_iter()
                .zip(all.drain(..))
                .map(|(k, v)| json!([k, v]))
                .collect();
            if back {
                pairs.reverse();
            }
            sorted(&mut pairs, |p| Ok(p[0].clone()))?;
            if back {
                pairs.reverse();
            }
            Value::Array(pairs.into_iter().map(|mut p| p[1].take()).collect())
        }
        "reverse" => match &v {
            Value::String(t) => s(t.chars().rev().collect::<String>()),
            other => Value::Array(list(other)?.into_iter().rev().collect()),
        },
        "min" | "max" => {
            let mut all = list(&v)?;
            sorted(&mut all, |v| Ok(v.clone()))?;
            let one = if name == "min" {
                all.first()
            } else {
                all.last()
            };
            one.cloned()
                .map_or_else(|| wrong(format!("the {name} of nothing")), Ok)?
        }
        "sum" => {
            let by = a.text(0, "attribute")?;
            let mut total = a.value(1, "start")?.unwrap_or(json!(0));
            for item in list(&v)? {
                let item = match &by {
                    Some(path) => dig(e, &item, path)?.get()?,
                    None => item,
                };
                total = sum(BinOpKind::Add, &total, &item)?;
            }
            total
        }
        "abs" => match v.as_i64() {
            Some(n) => json!(n.abs()),
            None => float(
                v.as_f64()
                    .map_or_else(|| wrong("that is not a number"), Ok)?
                    .abs(),
            ),
        },
        "round" => {
            let places = a
                .value(0, "precision")?
                .and_then(|p| p.as_i64())
                .unwrap_or(0);
            let how = a.text(1, "method")?.unwrap_or_else(|| "common".into());
            let by = 10f64.powi(places as i32);
            let n = v
                .as_f64()
                .map_or_else(|| wrong("that is not a number"), Ok)?
                * by;
            float(
                match how.as_str() {
                    "ceil" => n.ceil(),
                    "floor" => n.floor(),
                    // Python rounds a half to the even side.
                    _ => n.round_ties_even(),
                } / by,
            )
        }
        "map" => {
            if let Some(path) = a.text(99, "attribute")? {
                let other = a.value(99, "default")?;
                a.done(name)?;
                let mut out = Vec::new();
                for item in list(&v)? {
                    out.push(match (dig(e, &item, &path)?, &other) {
                        (V::Not(_), Some(other)) => other.clone(),
                        (got, _) => got.get()?,
                    });
                }
                return Ok(V::J(Value::Array(out)));
            }
            let which = text(&a.need(0, "filter")?);
            let mut out = Vec::new();
            for item in list(&v)? {
                let inner = Args {
                    pos: a.pos[1..].to_vec(),
                    named: a.named.clone(),
                };
                out.push(filter(e, &which, V::J(item), inner)?.get()?);
            }
            return Ok(V::J(Value::Array(out)));
        }
        "select" | "reject" | "selectattr" | "rejectattr" => {
            let by_part = name.ends_with("attr");
            let path = if by_part {
                Some(text(&a.need(0, "attribute")?))
            } else {
                None
            };
            let skip = usize::from(by_part);
            let which = a.text(skip, "test")?;
            let keep = name.starts_with("select");
            let mut out = Vec::new();
            for item in list(&v)? {
                let on = match &path {
                    Some(path) => dig(e, &item, path)?,
                    None => V::J(item.clone()),
                };
                let yes = match &which {
                    None => truthy(&on.get()?),
                    Some(which) => {
                        let inner = Args {
                            pos: a.pos[skip + 1..].to_vec(),
                            named: a.named.clone(),
                        };
                        test(e, which, on, inner)?
                    }
                };
                if yes == keep {
                    out.push(item);
                }
            }
            return Ok(V::J(Value::Array(out)));
        }
        "groupby" => return unsupported("the filter `groupby` is not done (yet)"),
        "items" | "dict2items" => {
            let Value::Object(map) = &v else {
                return wrong(format!("`{name}` was given something that is not a map"));
            };
            if name == "items" {
                Value::Array(map.iter().map(|(k, v)| json!([k, v])).collect())
            } else {
                let key = a.text(0, "key_name")?.unwrap_or_else(|| "key".into());
                let value = a.text(1, "value_name")?.unwrap_or_else(|| "value".into());
                Value::Array(
                    map.iter()
                        .map(|(k, v)| {
                            let mut one = Map::new();
                            one.insert(key.clone(), s(k.clone()));
                            one.insert(value.clone(), v.clone());
                            Value::Object(one)
                        })
                        .collect(),
                )
            }
        }
        "items2dict" => {
            let key = a.text(0, "key_name")?.unwrap_or_else(|| "key".into());
            let value = a.text(1, "value_name")?.unwrap_or_else(|| "value".into());
            let mut out = Map::new();
            for item in list(&v)? {
                out.insert(
                    text(&dig(e, &item, &key)?.get()?),
                    dig(e, &item, &value)?.get()?,
                );
            }
            Value::Object(out)
        }
        "dictsort" => {
            let mut pairs: Vec<Value> = match &v {
                Value::Object(map) => map.iter().map(|(k, v)| json!([k, v])).collect(),
                _ => return wrong("`dictsort` was given something that is not a map"),
            };
            sorted(&mut pairs, |p| Ok(s(text(&p[0]).to_lowercase())))?;
            Value::Array(pairs)
        }
        "combine" => {
            let deep = a.flag(99, "recursive")?;
            let mut all = vec![v];
            for i in 0..a.pos.len() {
                all.extend(a.value(i, "")?);
            }
            let mut out = Map::new();
            for one in all {
                match one {
                    Value::Object(map) => combine(&mut out, &map, deep),
                    Value::Array(maps) if maps.iter().all(Value::is_object) => {
                        for map in maps.iter().filter_map(Value::as_object) {
                            combine(&mut out, map, deep);
                        }
                    }
                    _ => return wrong("`combine` was given something that is not a map"),
                }
            }
            Value::Object(out)
        }
        "flatten" => {
            let deep = a.value(0, "levels")?.and_then(|n| n.as_i64()).unwrap_or(-1);
            let mut out = Vec::new();
            flatten(&list(&v)?, deep, &mut out);
            Value::Array(out)
        }
        "zip" => {
            let mut all = vec![list(&v)?];
            for i in 0..a.pos.len() {
                if let Some(more) = a.value(i, "")? {
                    all.push(list(&more)?);
                }
            }
            let n = all.iter().map(Vec::len).min().unwrap_or(0);
            Value::Array(
                (0..n)
                    .map(|i| all.iter().map(|l| l[i].clone()).collect())
                    .collect(),
            )
        }
        "product" => {
            let other = list(&a.need(0, "with")?)?;
            Value::Array(
                list(&v)?
                    .iter()
                    .flat_map(|x| other.iter().map(move |y| json!([x, y])))
                    .collect(),
            )
        }
        "ternary" => {
            let yes = a.take(0, "true_val").unwrap_or(V::J(Value::Null));
            let no = a.take(1, "false_val").unwrap_or(V::J(Value::Null));
            let none = a.take(2, "none_val");
            a.done(name)?;
            return Ok(match none {
                Some(none) if v.is_null() => none,
                _ if truthy(&v) => yes,
                _ => no,
            });
        }
        "basename" => {
            let t = text(&v);
            s(t.rsplit('/').next().unwrap_or(""))
        }
        "dirname" => {
            let t = text(&v);
            let head = t.rfind('/').map_or("", |at| &t[..=at]);
            let cut = head.trim_end_matches('/');
            s(if cut.is_empty() { head } else { cut })
        }
        "splitext" => {
            let t = text(&v);
            let from = t.rfind('/').map_or(0, |at| at + 1);
            match t[from..].rfind('.').filter(|at| *at > 0) {
                Some(at) => json!([t[..from + at], t[from + at..]]),
                None => json!([t, ""]),
            }
        }
        "quote" => {
            let t = text(&v);
            let safe = |c: char| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c);
            if !t.is_empty() && t.chars().all(safe) {
                s(t)
            } else {
                // The way Python's own `shlex.quote` spells it.
                s(format!("'{}'", t.replace('\'', "'\"'\"'")))
            }
        }
        "to_json" => s(json_text(&v, None, false)),
        "to_nice_json" => {
            let by = a.value(0, "indent")?.and_then(|n| n.as_u64()).unwrap_or(4);
            let sort = a.value(99, "sort_keys")?.is_none_or(|v| truthy(&v));
            s(json_text(&v, Some(by as usize), sort))
        }
        "from_json" => serde_json::from_str(&text(&v))
            .map_err(|e| Bad::Wrong(format!("that is not JSON. {e}")))?,
        "from_yaml" => yaml::one(&text(&v))?,
        "b64encode" => s(shell::packed(text(&v).as_bytes())),
        "b64decode" => s(unpacked(&text(&v))?),
        "hash" => match a.text(0, "hashtype")?.as_deref() {
            Some("sha256") => s(sha::of(text(&v).as_bytes())),
            _ => return unsupported("only `hash('sha256')` is done (yet)"),
        },
        "indent" => {
            let by =
                " ".repeat(a.value(0, "width")?.and_then(|n| n.as_u64()).unwrap_or(4) as usize);
            let first = a.flag(1, "first")?;
            let on = text(&v);
            let mut out = String::new();
            for (i, line) in on.split('\n').enumerate() {
                if i > 0 {
                    out.push('\n');
                }
                if !line.is_empty() && (i > 0 || first) {
                    out.push_str(&by);
                }
                out.push_str(line);
            }
            s(out)
        }
        "comment" => {
            let sign = match a.text(0, "style")?.as_deref() {
                None | Some("plain") => "# ",
                Some("erlang") => "% ",
                _ => return unsupported("`comment` in that style is not done (yet)"),
            };
            let mark = sign.trim_end();
            let lines: Vec<String> = text(&v)
                .split('\n')
                .map(|l| format!("{sign}{l}").trim_end().to_string())
                .collect();
            s(format!("{mark}\n{}\n{mark}", lines.join("\n")))
        }
        "type_debug" => s(match &v {
            Value::Null => "NoneType",
            Value::Bool(_) => "bool",
            Value::Number(n) if n.is_i64() || n.is_u64() => "int",
            Value::Number(_) => "float",
            Value::String(_) => "str",
            Value::Array(_) => "list",
            Value::Object(_) => "dict",
        }),
        other => return unsupported(format!("the filter `{other}` is not done (yet)")),
    };
    a.done(name)?;
    Ok(V::J(out))
}

/// Compare versions the loose way Ansible does unless told otherwise.
pub fn versions(a: &str, b: &str) -> Result<Ordering, Bad> {
    #[derive(PartialEq, Debug)]
    enum Part {
        N(u64),
        T(String),
    }
    fn parts(text: &str) -> Vec<Part> {
        let mut out = Vec::new();
        let mut word = String::new();
        let flush = |word: &mut String, out: &mut Vec<Part>| {
            if !word.is_empty() {
                out.push(word.parse().map_or_else(|_| Part::T(word.clone()), Part::N));
                word.clear();
            }
        };
        for c in text.chars() {
            let turn = word
                .chars()
                .last()
                .is_some_and(|l| l.is_ascii_digit() != c.is_ascii_digit());
            if c == '.' || turn {
                flush(&mut word, &mut out);
            }
            if c != '.' {
                word.push(c);
            }
        }
        flush(&mut word, &mut out);
        out
    }
    let (x, y) = (parts(a), parts(b));
    for (x, y) in x.iter().zip(&y) {
        let o = match (x, y) {
            (Part::N(x), Part::N(y)) => x.cmp(y),
            (Part::T(x), Part::T(y)) => x.cmp(y),
            _ => return wrong(format!("the versions {a} and {b} cannot be compared")),
        };
        if o != Ordering::Equal {
            return Ok(o);
        }
    }
    Ok(x.len().cmp(&y.len()))
}

pub fn test(e: &mut Eval<'_>, name: &str, on: V, mut a: Args) -> Result<bool, Bad> {
    match name {
        "defined" | "undefined" => {
            if let V::J(v) = &on {
                if let Some(why) = v.as_str().and(is_later(v)) {
                    return Err(Bad::Unknown(why));
                }
            }
            a.done(name)?;
            return Ok(matches!(on, V::Not(_)) == (name == "undefined"));
        }
        "failed" | "succeeded" | "success" | "changed" | "change" | "skipped" | "skip" => {
            a.done(name)?;
            let (key, want) = match name {
                "failed" => ("failed", true),
                "changed" | "change" => ("changed", true),
                "skipped" | "skip" => ("skipped", true),
                _ => ("failed", false),
            };
            if !matches!(&on, V::J(Value::Object(_)) | V::Not(_)) {
                return wrong(format!("`is {name}` needs what a task gave back"));
            }
            if let V::Not(name) = on {
                return Err(Bad::Undefined(name));
            }
            let got = match e.pick(on, &s(key))? {
                V::Not(_) => false,
                got => truthy(&got.get()?),
            };
            return Ok(got == want);
        }
        _ => {}
    }
    let v = on.get()?;
    let yes = match name {
        "none" => v.is_null(),
        "true" => v == json!(true),
        "false" => v == json!(false),
        "truthy" => truthy(&v),
        "falsy" => !truthy(&v),
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "number" => v.is_number() || v.is_boolean(),
        "integer" => v.is_i64() || v.is_u64(),
        "float" => v.is_f64(),
        "mapping" => v.is_object(),
        "sequence" | "iterable" => v.is_array() || v.is_string() || v.is_object(),
        "even" => v.as_i64().is_some_and(|n| n % 2 == 0),
        "odd" => v.as_i64().is_some_and(|n| n % 2 != 0),
        "divisibleby" => {
            let by = a.need(0, "num")?.as_i64().filter(|n| *n != 0);
            matches!((v.as_i64(), by), (Some(n), Some(by)) if n % by == 0)
        }
        "eq" | "equalto" | "==" | "sameas" => same(&v, &a.need(0, "b")?),
        "ne" | "!=" => !same(&v, &a.need(0, "b")?),
        "lt" | "lessthan" | "<" => order(&v, &a.need(0, "b")?)?.is_lt(),
        "le" | "<=" => order(&v, &a.need(0, "b")?)?.is_le(),
        "gt" | "greaterthan" | ">" => order(&v, &a.need(0, "b")?)?.is_gt(),
        "ge" | ">=" => order(&v, &a.need(0, "b")?)?.is_ge(),
        "in" => within(&v, &a.need(0, "seq")?)?,
        "contains" => within(&a.need(0, "b")?, &v)?,
        "subset" | "superset" | "issubset" | "issuperset" => {
            let other = walk(&a.need(0, "b")?)?;
            let mine = walk(&v)?;
            let (small, large) = if name.ends_with("subset") {
                (mine, other)
            } else {
                (other, mine)
            };
            small.iter().all(|v| large.iter().any(|o| same(o, v)))
        }
        "any" => walk(&v)?.iter().any(truthy),
        "all" => walk(&v)?.iter().all(truthy),
        "match" | "search" | "regex" => {
            let pattern = text(&a.need(0, "pattern")?);
            let pattern = if name == "match" {
                format!("\\A(?:{pattern})")
            } else {
                pattern
            };
            let re = regex(&pattern, a.flag(1, "ignorecase")?, a.flag(2, "multiline")?)?;
            re.is_match(&text(&v))
                .map_err(|e| Bad::Wrong(format!("the pattern gave up. {e}")))?
        }
        "version" | "version_compare" => {
            let other = text(&a.need(0, "version")?);
            let op = a.text(1, "operator")?.unwrap_or_else(|| "eq".into());
            let strict = a.flag(2, "strict")?;
            let kind = a.text(3, "version_type")?;
            if strict || kind.is_some_and(|k| k != "loose") {
                return unsupported("comparing versions in a strict way is not done (yet)");
            }
            let mine = text(&v);
            if mine.is_empty() || other.is_empty() {
                return wrong("a version to compare is empty");
            }
            let o = versions(&mine, &other)?;
            match op.as_str() {
                "==" | "=" | "eq" => o.is_eq(),
                "!=" | "<>" | "ne" => o.is_ne(),
                "<" | "lt" => o.is_lt(),
                "<=" | "le" => o.is_le(),
                ">" | "gt" => o.is_gt(),
                ">=" | "ge" => o.is_ge(),
                _ => return wrong(format!("`{op}` is not a way to compare")),
            }
        }
        // These ask about the machine Molda runs on, as Ansible does.
        "file" => std::path::Path::new(&text(&v)).is_file(),
        "directory" => std::path::Path::new(&text(&v)).is_dir(),
        "exists" => std::path::Path::new(&text(&v)).exists(),
        other => return unsupported(format!("the test `{other}` is not done (yet)")),
    };
    a.done(name)?;
    Ok(yes)
}

pub fn function(e: &mut Eval<'_>, name: &str, mut a: Args) -> Result<V, Bad> {
    let out = match name {
        "range" => {
            let mut n = Vec::new();
            for i in 0..a.pos.len() {
                n.push(
                    a.need(i, "stop")?
                        .as_i64()
                        .map_or_else(|| wrong("`range` needs whole numbers"), Ok)?,
                );
            }
            let (from, to, by) = match n[..] {
                [to] => (0, to, 1),
                [from, to] => (from, to, 1),
                [from, to, by] if by != 0 => (from, to, by),
                _ => return wrong("`range` was given the wrong numbers"),
            };
            let mut out = Vec::new();
            let mut at = from;
            while (by > 0 && at < to) || (by < 0 && at > to) {
                if out.len() > 100_000 {
                    return wrong("that range is too long");
                }
                out.push(json!(at));
                at += by;
            }
            Value::Array(out)
        }
        "dict" => {
            let mut out = Map::new();
            for (key, v) in a.named.drain(..) {
                out.insert(key, v.get()?);
            }
            Value::Object(out)
        }
        "lookup" | "query" | "q" => {
            let which = text(&a.need(0, "name")?);
            let which = which.rsplit('.').next().unwrap_or("").to_string();
            let mut found = Vec::new();
            let other = a.value(99, "default")?;
            let mut terms = Vec::new();
            for i in 1..a.pos.len() {
                match a.value(i, "")? {
                    Some(Value::Array(list)) => terms.extend(list),
                    Some(one) => terms.push(one),
                    None => {}
                }
            }
            if which == "first_found" {
                let hit =
                    super::one::first_found(&Value::Array(std::mem::take(&mut terms)), &|f, n| {
                        e.names().file(f, n)
                    })?;
                found.extend(hit.map(s));
            }
            if which == "varnames" {
                let all = e.names().all()?;
                for term in std::mem::take(&mut terms) {
                    let re = regex(&text(&term), false, false)?;
                    found.extend(
                        all.iter()
                            .filter(|n| re.is_match(n.as_str()).unwrap_or(false))
                            .cloned()
                            .map(s),
                    );
                }
            }
            for term in terms {
                let term = text(&term);
                found.push(match which.as_str() {
                    "env" => match (std::env::var(&term), &other) {
                        (Ok(v), _) => s(v),
                        (Err(_), Some(other)) => other.clone(),
                        (Err(_), None) => s(""),
                    },
                    "vars" => match (e.expression(&term)?, &other) {
                        (V::Not(_), Some(other)) => other.clone(),
                        (got, _) => got.get()?,
                    },
                    "file" => {
                        let Some(path) = e.names().file("files", &term) else {
                            return wrong(format!("the file {term} is not in this folder"));
                        };
                        let text = super::vault::read_text(&path)
                            .map_err(|e| Bad::Wrong(format!("{term} could not be read. {e}")))?;
                        s(text.trim_end())
                    }
                    "password" => s(password(e, &term, &mut a)?),
                    other => return unsupported(format!("the lookup `{other}` is not done (yet)")),
                });
            }
            if name == "lookup" {
                match found.len() {
                    1 => found.remove(0),
                    _ => s(found.iter().map(text).collect::<Vec<_>>().join(",")),
                }
            } else {
                Value::Array(found)
            }
        }
        other => return unsupported(format!("the function `{other}` is not done (yet)")),
    };
    a.done(name)?;
    Ok(V::J(out))
}

/// A password that is made up once and then kept in a file on this machine.
fn password(e: &mut Eval<'_>, term: &str, a: &mut Args) -> Result<String, Bad> {
    let mut words = term.split(' ');
    let place = words.next().unwrap_or("").to_string();
    let mut length = a.value(99, "length")?.map(|v| text(&v));
    let mut chars = a.value(99, "chars")?.map(|v| match v {
        Value::Array(list) => list.iter().map(text).collect::<Vec<_>>().join(","),
        one => text(&one),
    });
    for word in words.filter(|w| !w.is_empty()) {
        match word.split_once('=') {
            Some(("length", n)) => length = Some(n.into()),
            Some(("chars", c)) => chars = Some(c.into()),
            _ => {
                return unsupported(format!(
                    "`{word}` in the lookup `password` is not done (yet)"
                ));
            }
        }
    }
    let length: usize = match length.as_deref().unwrap_or("20").parse() {
        Ok(n) if (1..=4096).contains(&n) => n,
        _ => return wrong("the lookup `password` was given no good `length`"),
    };
    let from = chars.unwrap_or_else(|| "ascii_letters,digits,.:-_".into());
    let mut signs: Vec<char> = Vec::new();
    // Two commas in a row stand for one.
    for part in from.replace(",,", "\u{1}").split(',') {
        let more: Vec<char> = match part {
            "ascii_letters" => ('a'..='z').chain('A'..='Z').collect(),
            "ascii_lowercase" => ('a'..='z').collect(),
            "ascii_uppercase" => ('A'..='Z').collect(),
            "digits" => ('0'..='9').collect(),
            "hexdigits" => ('0'..='9').chain('a'..='f').chain('A'..='F').collect(),
            "punctuation" => ('!'..='~').filter(char::is_ascii_punctuation).collect(),
            other => other
                .chars()
                .map(|c| if c == '\u{1}' { ',' } else { c })
                .collect(),
        };
        signs.extend(more);
    }
    signs.sort_unstable();
    signs.dedup();
    if signs.is_empty() {
        return wrong("the lookup `password` was given no signs to choose from");
    }
    if signs.len() > 256 {
        return unsupported("that many signs in the lookup `password` are not done (yet)");
    }
    let fresh = || -> Result<String, Bad> {
        let mut out = String::new();
        // What does not fit evenly is thrown away, or some signs would come
        // up more often than others.
        let even = 256 - 256 % signs.len();
        while out.chars().count() < length {
            let mut one = [0u8; 1];
            getrandom::fill(&mut one)
                .map_err(|e| Bad::Wrong(format!("no password could be made. {e}")))?;
            if usize::from(one[0]) < even {
                out.push(signs[usize::from(one[0]) % signs.len()]);
            }
        }
        Ok(out)
    };
    let not_yet = || {
        Err(Bad::Unknown(
            "the password is only made during the run".into(),
        ))
    };
    if place == "/dev/null" {
        if e.names().planning() {
            return not_yet();
        }
        return Ok(super::vault::Secret::new(fresh()?).show().to_string());
    }
    let Some(path) = e.names().beside(&place) else {
        return unsupported("the lookup `password` is not done here (yet)");
    };
    if let Ok(body) = super::vault::read_text(&path) {
        let line = body.trim_end();
        let line = line.split_once(" salt=").map_or(line, |(p, _)| p);
        return Ok(super::vault::Secret::new(line).show().to_string());
    }
    if e.names().planning() {
        return not_yet();
    }
    let word = fresh()?;
    let write = || -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        // Another host may be making the same one right now, and whoever comes
        // first is right.
        let half = path.with_extension(format!("{:?}.molda", std::thread::current().id()));
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&half)?
            .write_all(format!("{word}\n").as_bytes())?;
        let linked = std::fs::hard_link(&half, &path);
        let _ = std::fs::remove_file(&half);
        match linked {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
            _ => Ok(()),
        }
    };
    write().map_err(|e| {
        Bad::Wrong(format!(
            "the password could not be kept in {}. {e}",
            path.display()
        ))
    })?;
    let kept = super::vault::read_text(&path).map_err(|e| Bad::Wrong(e.to_string()))?;
    Ok(super::vault::Secret::new(kept.trim_end())
        .show()
        .to_string())
}

/// Text with `%s` and the like in it, filled in the way Python does.
pub fn percent(shape: &str, given: &[Value], named: &Map<String, Value>) -> Result<String, Bad> {
    let (mut out, mut used) = (String::new(), 0);
    let mut rest = shape;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let mut name = None;
        if let Some(inner) = rest.strip_prefix('(') {
            let Some((n, more)) = inner.split_once(')') else {
                return wrong(format!("`{shape}` is not a shape to fill in"));
            };
            name = Some(n);
            rest = more;
        }
        let end = rest
            .find(|c: char| !"-+ 0#.123456789".contains(c))
            .unwrap_or(rest.len());
        let (how, more) = rest.split_at(end);
        let Some(kind) = more.chars().next() else {
            return wrong(format!("`{shape}` is not a shape to fill in"));
        };
        rest = &more[kind.len_utf8()..];
        if kind == '%' {
            out.push('%');
            continue;
        }
        let value = match name {
            Some(n) => named.get(n),
            None => {
                used += 1;
                given.get(used - 1)
            }
        };
        let Some(value) = value else {
            return wrong(format!("`{shape}` asks for more values than it was given"));
        };
        let size = how.trim_start_matches(['-', '+', ' ', '0', '#']);
        let flags = &how[..how.len() - size.len()];
        let (width, dot) = size
            .split_once('.')
            .map_or((size, None), |(w, d)| (w, Some(d)));
        let width: usize = width.parse().unwrap_or(0);
        let dot = dot.map(|d| d.parse::<usize>().unwrap_or(0));
        let number = || {
            value
                .as_f64()
                .or_else(|| value.as_bool().map(|b| f64::from(u8::from(b))))
                .map_or_else(|| wrong(format!("`%{kind}` needs a number")), Ok)
        };
        if flags.contains('#') || width > 10_000 || dot.is_some_and(|d| d > 100) {
            return unsupported(format!("`{shape}` is not a shape Molda fills in (yet)"));
        }
        let mut body = match kind {
            's' => text(value)
                .chars()
                .take(dot.unwrap_or(usize::MAX))
                .collect(),
            'd' | 'i' | 'x' | 'X' | 'o' if dot.is_none() => {
                let n = value
                    .as_i64()
                    .map_or_else(|| number().map(|f| f.trunc() as i64), Ok)?;
                let u = n.unsigned_abs();
                let digits = match kind {
                    'x' => format!("{u:x}"),
                    'X' => format!("{u:X}"),
                    'o' => format!("{u:o}"),
                    _ => u.to_string(),
                };
                format!("{}{digits}", if n < 0 { "-" } else { "" })
            }
            'f' | 'F' => format!("{:.*}", dot.unwrap_or(6), number()?),
            _ => return unsupported(format!("`%{kind}` is not done (yet)")),
        };
        if kind != 's' && !body.starts_with('-') {
            if flags.contains('+') {
                body.insert(0, '+');
            } else if flags.contains(' ') {
                body.insert(0, ' ');
            }
        }
        let gap = width.saturating_sub(body.chars().count());
        if flags.contains('-') {
            body.push_str(&" ".repeat(gap));
        } else if flags.contains('0') && kind != 's' {
            let at = usize::from(body.starts_with(['-', '+', ' ']));
            body.insert_str(at, &"0".repeat(gap));
        } else {
            body.insert_str(0, &" ".repeat(gap));
        }
        out.push_str(&body);
    }
    out.push_str(rest);
    if used < given.len() {
        return wrong(format!("`{shape}` was given more values than it asks for"));
    }
    Ok(out)
}

/// The methods of Python's text, lists and maps that playbooks lean on.
pub fn method(e: &mut Eval<'_>, on: V, name: &str, mut a: Args) -> Result<V, Bad> {
    if let ("get", V::Host(_) | V::Hosts) = (name, &on) {
        let key = a.need(0, "key")?;
        let other = a.take(1, "default").unwrap_or(V::J(Value::Null));
        return Ok(match e.pick(on, &key)? {
            V::Not(_) => other,
            got => got,
        });
    }
    let v = match on {
        // An open map can say what it holds, just not what it lacks.
        V::J(Value::Object(map)) if name == "get" => Value::Object(map),
        on => on.get()?,
    };
    if matches!(name, "items" | "keys" | "values" | "join") {
        whole(&v)?;
    }
    let out = match (&v, name) {
        (Value::Object(_), "get") => {
            let key = a.need(0, "key")?;
            let other = a.take(1, "default").unwrap_or(V::J(Value::Null));
            a.done(name)?;
            return Ok(match e.pick(V::J(v), &key)? {
                V::Not(_) => other,
                got => got,
            });
        }
        (Value::Object(map), "items") => {
            Value::Array(map.iter().map(|(k, v)| json!([k, v])).collect())
        }
        (Value::Object(map), "keys") => {
            Value::Array(map.keys().cloned().map(Value::String).collect())
        }
        (Value::Object(map), "values") => Value::Array(map.values().cloned().collect()),
        (Value::String(t), "startswith" | "endswith") => {
            let parts = match a.need(0, "prefix")? {
                Value::Array(list) => list,
                one => vec![one],
            };
            let start = name == "startswith";
            json!(parts.iter().map(text).any(|p| if start {
                t.starts_with(&p)
            } else {
                t.ends_with(&p)
            }))
        }
        (Value::String(_), "lower" | "upper" | "title" | "capitalize" | "replace") => {
            return filter(e, name, V::J(v), a);
        }
        (Value::String(t), "strip" | "lstrip" | "rstrip") => {
            let chars = a.text(0, "chars")?;
            let cut = |c: char| chars.as_ref().map_or(c.is_whitespace(), |l| l.contains(c));
            s(match name {
                "strip" => t.trim_matches(cut),
                "lstrip" => t.trim_start_matches(cut),
                _ => t.trim_end_matches(cut),
            })
        }
        (Value::String(t), "split") => {
            let by = a.text(0, "sep")?;
            let most = a
                .value(1, "maxsplit")?
                .and_then(|n| n.as_i64())
                .unwrap_or(-1);
            match by {
                Some(by) if by.is_empty() => return wrong("nothing to split on"),
                Some(by) if most >= 0 => {
                    Value::Array(t.splitn(most as usize + 1, by.as_str()).map(s).collect())
                }
                Some(by) => Value::Array(t.split(by.as_str()).map(s).collect()),
                None if most < 0 => Value::Array(t.split_whitespace().map(s).collect()),
                None => return unsupported("that way of splitting is not done (yet)"),
            }
        }
        (Value::String(t), "splitlines") => Value::Array(t.lines().map(s).collect()),
        (Value::String(t), "join") => {
            let list = walk(&a.need(0, "iterable")?)?;
            s(list.iter().map(text).collect::<Vec<_>>().join(t))
        }
        (Value::String(t), "find") => {
            let part = text(&a.need(0, "sub")?);
            json!(
                t.find(&part)
                    .map_or(-1, |at| t[..at].chars().count() as i64)
            )
        }
        (Value::String(t), "isdigit") => {
            json!(!t.is_empty() && t.chars().all(|c| c.is_ascii_digit()))
        }
        (Value::Array(list), "count") => {
            let one = a.need(0, "value")?;
            json!(list.iter().filter(|v| same(v, &one)).count())
        }
        (Value::Array(list), "index") => {
            let one = a.need(0, "value")?;
            match list.iter().position(|v| same(v, &one)) {
                Some(at) => json!(at),
                None => return wrong(format!("{} is not in the list", text(&one))),
            }
        }
        (Value::Array(_), "union" | "intersect" | "difference") => {
            return filter(e, name, V::J(v), a);
        }
        _ => return unsupported(format!("the method `{name}` is not done (yet)")),
    };
    a.done(name)?;
    Ok(V::J(out))
}

/// True when an argument is to be left out.
pub fn omitted(v: &Value) -> bool {
    v.as_str() == Some(OMIT)
}

#[cfg(test)]
mod tests {
    #[test]
    fn fills_in_percent_signs_the_way_python_does() {
        let go = |shape: &str, v: Value| percent(shape, v.as_array().expect("a list"), &Map::new());
        assert_eq!(
            go("%05d|%-4s|%4s|%.2f|%x|%%", json!([3, "a", "b", 1.5, 255])).expect("fills"),
            "00003|a   |   b|1.50|ff|%"
        );
        assert_eq!(go("%05d %+d", json!([-3, 4])).expect("fills"), "-0003 +4");
        assert!(go("%s %s", json!([1])).is_err());
        assert!(go("%s", json!([1, 2])).is_err());
        assert!(go("%r", json!([1])).is_err());
    }

    use super::super::jinja::{Names, OPEN, later};
    use super::*;
    use std::collections::HashMap;

    fn names() -> HashMap<String, Value> {
        let all = json!({
            "port": 8080, "on": true, "none": null, "users": [{"name": "b", "uid": 2}, {"name": "a", "uid": 1}],
            "site": "web-{{ port }}", "loop_a": "{{ loop_a }}", "words": ["x", "y'z"],
            "map": {"a": 1, "b": {"c": 2}}, "later": later("a command has to run"),
            "ran": {"changed": true, OPEN: "a command has to run"}, "path": "/etc/nginx/a.conf",
            "outer": "{{ missing }}", "deb": {"version": "12.4"},
        });
        all.as_object()
            .expect("a map")
            .clone()
            .into_iter()
            .collect()
    }

    fn fill(source: &str) -> Result<Value, Bad> {
        let names = names();
        Eval::new(&names as &dyn Names).fill(&s(source))
    }

    fn when(source: &str) -> Result<bool, Bad> {
        let names = names();
        Eval::new(&names as &dyn Names).truth(&s(source))
    }

    #[test]
    fn prints_what_python_prints() {
        for (source, want) in [
            ("{{ port }}", json!(8080)),
            ("p={{ port }}", json!("p=8080")),
            ("{{ on }}", json!(true)),
            ("x{{ on }}", json!("xTrue")),
            ("{{ 'x' ~ on }}", json!("xTrue")),
            ("[{{ none }}]", json!("[]")),
            ("{{ words }} ", json!("['x', \"y'z\"] ")),
            ("{{ map }} ", json!("{'a': 1, 'b': {'c': 2}} ")),
            ("{{ site }}/{{ site }}", json!("web-8080/web-8080")),
            ("{{ 7 // 2 }} {{ 7 / 2 }} {{ -7 % 3 }}", json!("3 3.5 2")),
            ("{{ 4 / 2 }} ", json!("2.0 ")),
            ("{{ '%s-%03d' % ('a', 7) }}", json!("a-007")),
        ] {
            assert_eq!(fill(source).expect(source), want, "{source}");
        }
    }

    #[test]
    fn filters_do_what_ansible_does() {
        for (source, want) in [
            ("{{ missing | default('x') }}", json!("x")),
            ("{{ map.nope.deeper | default(3) }}", json!(3)),
            ("{{ '' | default('x', true) }}", json!("x")),
            ("{{ outer | default('x') }}", json!("x")),
            (
                "{{ users | map(attribute='name') | sort | join(',') }}",
                json!("a,b"),
            ),
            (
                "{{ users | selectattr('uid', 'gt', 1) | map(attribute='name') | list }}",
                json!(["b"]),
            ),
            (
                "{{ users | sort(attribute='uid') | map(attribute='uid') | list }}",
                json!([1, 2]),
            ),
            (
                "{{ map | combine({'b': {'d': 3}}, recursive=True) }}",
                json!({"a": 1, "b": {"c": 2, "d": 3}}),
            ),
            (
                "{{ map | dict2items | first }}",
                json!({"key": "a", "value": 1}),
            ),
            ("{{ path | basename }}", json!("a.conf")),
            ("{{ path | dirname }}", json!("/etc/nginx")),
            (
                "{{ 'a1b22' | regex_replace('[0-9]+', '<\\\\g<0>>') }}",
                json!("a<1>b<22>"),
            ),
            (
                "{{ 'v1.2' | regex_search('v(\\\\d+)', '\\\\1') }}",
                json!(["1"]),
            ),
            ("{{ 'yes' | bool }}", json!(true)),
            ("{{ '12' | int + 1 }}", json!(13)),
            (
                "{{ map | to_json }}",
                json!("{\"a\": 1, \"b\": {\"c\": 2}}"),
            ),
            ("{{ on | ternary('y', 'n') }}", json!("y")),
            ("{{ [1, [2, [3]]] | flatten }}", json!([1, 2, 3])),
            ("{{ 'a b' | quote }}", json!("'a b'")),
            ("{{ 'aGk=' | b64decode }}", json!("hi")),
            ("{{ 'managed' | comment }}", json!("#\n# managed\n#")),
        ] {
            assert_eq!(fill(source).expect(source), want, "{source}");
        }
    }

    #[test]
    fn conditions() {
        for (source, want) in [
            ("port == 8080 and on", true),
            ("port == '8080'", false),
            ("missing is not defined", true),
            ("missing is defined and missing.x == 1", false),
            ("map.b.c in [1, 2]", true),
            ("'x' in words", true),
            ("deb.version is version('9', '>=')", true),
            ("deb.version is version('12.10', '<')", true),
            ("path is match('/etc')", true),
            ("path is match('nginx')", false),
            ("not on or users | length > 1", true),
            ("ran is changed", true),
            ("later is defined", true),
            ("ran.stdout == 'x' and port == 1", false),
        ] {
            assert_eq!(when(source).expect(source), want, "{source}");
        }
    }

    #[test]
    fn tells_a_mistake_from_a_maybe_from_a_gap() {
        assert!(matches!(when("missing"), Err(Bad::Undefined(_))));
        assert!(matches!(fill("a {{ map.nope }}"), Err(Bad::Undefined(_))));
        assert!(matches!(when("ran.stdout == 'x'"), Err(Bad::Unknown(_))));
        assert!(matches!(
            when("ran.stdout is defined"),
            Err(Bad::Unknown(_))
        ));
        assert!(matches!(fill("{{ later }}"), Err(Bad::Unknown(_))));
        assert!(matches!(
            fill("{{ port | nonsense }}"),
            Err(Bad::Unsupported(_))
        ));
        assert!(matches!(
            fill("{{ [1] | sort(odd=1) }}"),
            Err(Bad::Unsupported(_))
        ));
        assert!(matches!(fill("{{ loop_a }}"), Err(Bad::Wrong(_))));
    }

    #[test]
    fn writes_a_template_the_way_ansible_does() {
        let names = names();
        let got = Eval::new(&names)
            .file("{% for u in users %}\n{{ loop.index }} {{ u.name }}\n{% endfor %}\n{% if on %}\nlisten {{ port }};\n{% endif %}\n{% set x = 3 %}\nx {{ x }}\n")
            .expect("it renders");
        assert_eq!(got, "1 b\n2 a\nlisten 8080;\nx 3\n");
    }

    #[test]
    fn a_dollar_and_a_bracket_mean_what_they_mean_in_python() {
        let yes = |p: &str, t: &str| regex(p, false, false).expect(p).is_match(t).expect(p);
        assert!(yes("^a$", "a\n"));
        assert!(!yes("^a$", "a\nb"));
        assert!(yes("^[^#]a[[]x$", "ba[x"));
        assert!(yes("(?<!b)a", "ca"));
    }
}
