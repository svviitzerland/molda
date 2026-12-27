//! A plan and a state hold passwords in clear text. This is the one gate every
//! value passes before it can reach the map, the interface or a log line.

use serde_json::Value;

/// Attribute names that are a secret whatever the provider says.
const NEVER: [&str; 10] = [
    "password",
    "secret",
    "token",
    "private_key",
    "certificate",
    "passphrase",
    "credential",
    "api_key",
    "access_key",
    "session",
];

/// Is this attribute safe to show, given the `sensitive_values` beside it.
pub fn safe_address(sensitive: Option<&Value>, key: &str) -> bool {
    let low = key.to_ascii_lowercase();
    if NEVER.iter().any(|bad| low.contains(bad)) {
        return false;
    }
    match sensitive.and_then(|s| s.get(key)) {
        // Terraform writes `true`, or a shape of trues, for what it hides.
        Some(Value::Bool(true)) => false,
        Some(Value::Object(_)) | Some(Value::Array(_)) => false,
        _ => true,
    }
}

/// Take a line of output and give back one that is safe to keep. Terraform and
/// Ansible hide their own secrets, so this only catches what slips past them.
pub fn line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for part in text.split_inclusive('\n') {
        let low = part.to_ascii_lowercase();
        if NEVER.iter().any(|bad| low.contains(bad)) && part.contains('=') {
            // Keep the name, drop the value.
            if let Some((name, _)) = part.split_once('=') {
                out.push_str(name.trim_end());
                out.push_str("= (hidden)\n");
                continue;
            }
        }
        out.push_str(part);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hides_what_terraform_marked() {
        let s = json!({"public_ip": false, "password": true});
        assert!(safe_address(Some(&s), "public_ip"));
        assert!(!safe_address(Some(&s), "password"));
    }

    #[test]
    fn hides_a_secret_name_even_when_nothing_is_marked() {
        assert!(!safe_address(None, "db_password"));
        assert!(safe_address(None, "private_ip"));
    }

    #[test]
    fn keeps_the_name_and_drops_the_value() {
        let got = line("ok: setting admin_password=hunter2\n");
        assert!(got.contains("admin_password"));
        assert!(!got.contains("hunter2"));
    }
}
