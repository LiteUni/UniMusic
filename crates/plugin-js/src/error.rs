use quickjs_oxide::engine::api::core::{Runtime, RuntimeError};

pub(crate) fn clean_js_error_output(raw: &str) -> String {
    let mut msg_lines: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_stack_frame = line.starts_with("    at ")
            || (trimmed.starts_with("at ")
                && (trimmed.contains('(') || trimmed.contains("<input>") || trimmed.contains(':')));
        if is_stack_frame {
            break;
        }
        if trimmed.starts_with('{') && !msg_lines.is_empty() {
            break;
        }
        msg_lines.push(trimmed);
    }
    let joined = if msg_lines.is_empty() {
        raw.trim().to_owned()
    } else {
        msg_lines.join(": ")
    };
    let mut stripped = joined.trim();
    for prefix in ["Uncaught ", "AxiosError: ", "Error: "] {
        if let Some(rest) = stripped.strip_prefix(prefix) {
            let rest = rest.trim();
            if !rest.is_empty() {
                stripped = rest;
            }
        }
    }
    stripped.to_owned()
}

pub(crate) fn format_runtime_error(runtime: &Runtime, err: impl Into<RuntimeError>) -> String {
    match err.into() {
        RuntimeError::Exception(val) => runtime.print_value(&val).map_or_else(
            |_| "JavaScript exception".to_owned(),
            |raw| clean_js_error_output(&raw),
        ),
        RuntimeError::Interrupted => "JavaScript execution interrupted (timeout)".to_owned(),
        other => other.to_string(),
    }
}
