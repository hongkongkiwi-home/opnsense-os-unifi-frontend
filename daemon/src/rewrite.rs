//! Pure response-header rewrites: these make the controller framable inside
//! the OPNsense page and bind its session cookies to the firewall host.

/// Remove the `frame-ancestors` directive, keep the rest of the CSP.
/// Returns None when nothing remains, so the header can be dropped.
pub fn strip_frame_ancestors(value: &[u8]) -> Option<Vec<u8>> {
    let kept: Vec<&[u8]> = value
        .split(|byte| *byte == b';')
        .map(strip_ascii_ws)
        .filter(|directive| {
            !directive
                .to_ascii_lowercase()
                .starts_with(b"frame-ancestors")
        })
        .filter(|directive| !directive.is_empty())
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(&b"; "[..]))
    }
}

/// Bind the controller cookie to the proxy host: drop `Domain`, and soften
/// `SameSite=None` to `Lax` so the session still works inside the frame.
pub fn sanitize_set_cookie(value: &[u8]) -> Vec<u8> {
    let mut parts = value.split(|byte| *byte == b';');
    let mut kept = vec![trim_ascii_ws(parts.next().unwrap_or(&[]))];
    for attribute in parts {
        let attribute = trim_ascii_ws(attribute);
        let lowered = attribute.to_ascii_lowercase();
        if lowered.starts_with(b"domain=") {
            continue;
        }
        if lowered.starts_with(b"samesite=none") {
            kept.push(b"SameSite=Lax".as_slice());
            continue;
        }
        if !attribute.is_empty() {
            kept.push(attribute);
        }
    }
    kept.join(&b"; "[..])
}

fn strip_ascii_ws(input: &[u8]) -> &[u8] {
    let mut start = 0;
    let mut end = input.len();
    while start < end && (input[start] == b' ' || input[start] == b'\t') {
        start += 1;
    }
    while end > start && (input[end - 1] == b' ' || input[end - 1] == b'\t') {
        end -= 1;
    }
    &input[start..end]
}

fn trim_ascii_ws(input: &[u8]) -> &[u8] {
    strip_ascii_ws(input)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_ancestors_removed_but_policy_kept() {
        let value = b"default-src 'self'; frame-ancestors 'none'; script-src 'self'";
        assert_eq!(
            strip_frame_ancestors(value).unwrap(),
            b"default-src 'self'; script-src 'self'".as_slice()
        );
    }

    #[test]
    fn policy_with_only_frame_ancestors_is_dropped() {
        assert_eq!(strip_frame_ancestors(b"frame-ancestors 'none'"), None);
    }

    #[test]
    fn set_cookie_domain_and_samesite() {
        let cleaned = sanitize_set_cookie(
            b"TOKEN=1; Path=/; Domain=1.2.3.4; SameSite=None; Secure; HttpOnly",
        );
        let cleaned = String::from_utf8(cleaned).unwrap();
        assert!(!cleaned.contains("Domain="));
        assert!(cleaned.contains("SameSite=Lax"));
        assert!(cleaned.contains("Secure"));
        assert!(cleaned.starts_with("TOKEN=1"));
    }

    #[test]
    fn unrelated_samesite_survives() {
        let cleaned = sanitize_set_cookie(b"TOKEN=1; SameSite=Lax");
        assert_eq!(cleaned, b"TOKEN=1; SameSite=Lax".as_slice());
    }
}
