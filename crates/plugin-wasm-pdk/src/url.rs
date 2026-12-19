use std::hint::likely;

const HEX_UPPER: &[u8; 16] = b"0123456789ABCDEF";

fn push_encoded_component(out: &mut String, input: &str) {
    for byte in input.bytes() {
        if likely(byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX_UPPER[usize::from(byte >> 4)] as char);
            out.push(HEX_UPPER[usize::from(byte & 0x0F)] as char);
        }
    }
}

#[must_use]
pub fn encode_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    push_encoded_component(&mut out, input);
    out
}

#[must_use]
pub fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for seg in path.split('/').intersperse("/") {
        if seg == "/" {
            out.push('/');
        } else {
            push_encoded_component(&mut out, seg);
        }
    }
    out
}

#[must_use]
pub fn query_string<I, K, V>(pairs: I) -> String
where
    I: IntoIterator<Item = (K, V)>,
    K: AsRef<str>,
    V: AsRef<str>,
{
    let mut out = String::new();
    for (idx, (k, v)) in pairs.into_iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        push_encoded_component(&mut out, k.as_ref());
        out.push('=');
        push_encoded_component(&mut out, v.as_ref());
    }
    out
}

#[must_use]
pub fn extract_host(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || b == b'\\')
    {
        return None;
    }

    let rest = if let Some((scheme, after)) = trimmed.split_once("://") {
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            return None;
        }
        after
    } else {
        trimmed
    };

    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = if trimmed.contains("://") {
        authority
            .rsplit_once('@')
            .map_or(authority, |(_, right)| right)
    } else {
        if authority.contains('@') {
            return None;
        }
        authority
    };

    let host = if let Some(inner) = hostport.strip_prefix('[') {
        let (addr, suffix) = inner.split_once(']')?;
        if !suffix.is_empty() {
            let port = suffix.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        addr
    } else if let Some((name, port)) = hostport.split_once(':') {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        name
    } else {
        hostport
    };

    if host.is_empty() || host.contains(['[', ']', ':']) && !hostport.starts_with('[') {
        return None;
    }
    Some(host.to_owned())
}
