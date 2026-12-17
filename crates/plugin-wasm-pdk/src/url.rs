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
    let rest = raw_url
        .split_once("://")
        .map_or(raw_url, |(_, after)| after);
    let authority = rest.split(['/', '?', '#']).next()?;
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, right)| right);
    let host = hostport.strip_prefix('[').map_or_else(
        || hostport.split(':').next(),
        |inner| inner.split(']').next(),
    )?;
    (!host.is_empty()).then(|| host.to_owned())
}
