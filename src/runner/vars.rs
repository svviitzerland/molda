//! Filling in `{{ name }}`.
//!
//! Molda does the plain case and refuses the rest out loud. A filter or an
//! expression is not guessed at, because a wrong guess here would show a
//! person a change that is not the one that will happen.

/// What a host and its play know, as plain pairs.
pub type Known = Vec<(String, String)>;

pub fn look(known: &Known, name: &str) -> Option<String> {
    known
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.clone())
}

/// Put the values in. The error says what stopped it, in words a person reads.
pub fn fill(text: &str, known: &Known) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("}}") else {
            return Err("a `{{` was never closed".into());
        };
        let inside = rest[start + 2..start + end].trim();
        rest = &rest[start + end + 2..];

        if inside.contains('|') {
            return Err(format!(
                "`{inside}` uses a filter, which Molda does not do (yet)"
            ));
        }
        if inside.contains(' ') || inside.contains('(') || inside.contains('+') {
            return Err(format!(
                "`{inside}` is an expression, which Molda does not work out (yet)"
            ));
        }
        match look(known, inside) {
            Some(value) => out.push_str(&value),
            None => return Err(format!("nothing here says what `{inside}` is")),
        }
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Known {
        vec![
            ("port".into(), "8080".into()),
            ("name".into(), "web-1".into()),
        ]
    }

    #[test]
    fn fills_in_what_it_knows() {
        assert_eq!(
            fill("listen {{ port }}", &known()).expect("filled"),
            "listen 8080"
        );
        assert_eq!(
            fill("{{name}}-{{ port }}", &known()).expect("filled"),
            "web-1-8080"
        );
        assert_eq!(
            fill("nothing here", &known()).expect("filled"),
            "nothing here"
        );
    }

    #[test]
    fn says_what_it_cannot_do() {
        assert!(
            fill("{{ port | int }}", &known())
                .expect_err("a filter stops it")
                .contains("filter")
        );
        assert!(
            fill("{{ a + b }}", &known())
                .expect_err("an expression stops it")
                .contains("expression")
        );
        assert!(
            fill("{{ missing }}", &known())
                .expect_err("an unknown name stops it")
                .contains("missing")
        );
    }
}
