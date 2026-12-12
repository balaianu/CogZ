//! Agent hook payloads: capped stdin read and field extraction, tolerant
//! of payloads truncated at the size cap.

/// Fields recovered from the agent's hook stdin payload.
#[derive(Default)]
pub(super) struct HookStdinFields {
    pub(super) prompt: Option<String>,
    pub(super) tool_name: Option<String>,
    pub(super) tool_result: Option<String>,
    pub(super) file_path: Option<String>,
    /// The consumer's own name for the firing event. Devin, Claude,
    /// Codex, and Gemini all send `hook_event_name` on stdin; echoing
    /// it back in `hookSpecificOutput` keeps the output under the
    /// event's own schema when a native event is aliased to a
    /// different lifecycle event (PostCompaction → session_start)
    /// or uses names we do not map (Gemini's BeforeAgent).
    pub(super) hook_event_name: Option<String>,
}

/// Parse stdin for agent hook payload fields. Agent hook systems
/// (Devin, Claude Code) pass event data as JSON on stdin. Extracts:
/// - `prompt` (UserPromptSubmit)
/// - `tool_name` (PreToolUse, PostToolUse, PermissionRequest)
/// - `tool_response.output` or `tool_response.error` (PostToolUse)
/// - `tool_input.file_path` (PostToolUse for edit/write tools)
/// - `hook_event_name` (echoed back in hookSpecificOutput)
///
/// Returns the default (all-None) fields if stdin is empty or not
/// valid JSON.
pub(super) fn parse_hook_stdin() -> HookStdinFields {
    let mut stdin_buf = std::io::stdin();
    let (bytes, capped) = read_stdin_capped(&mut stdin_buf);
    if bytes.is_empty() {
        return HookStdinFields::default();
    }

    let stdin = String::from_utf8_lossy(&bytes);
    parse_hook_payload(&stdin, capped)
}

/// Read a hook payload into a byte buffer capped at 1 MiB. Returns
/// (bytes, capped) — `capped` is true when the input exceeded the
/// cap, in which case the remainder is drained to a sink so the
/// writer's pipe doesn't break. Decoding happens once, at the
/// caller: per-chunk `from_utf8_lossy` corrupts multi-byte
/// characters that span a read boundary.
pub(super) fn read_stdin_capped(reader: &mut impl std::io::Read) -> (Vec<u8>, bool) {
    const MAX_STDIN_BYTES: usize = 1024 * 1024;
    let mut bytes = Vec::new();
    let mut buf = vec![0u8; 8192];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        if bytes.len() + n > MAX_STDIN_BYTES {
            let remaining = MAX_STDIN_BYTES - bytes.len();
            bytes.extend_from_slice(&buf[..remaining]);
            let _ = std::io::copy(reader, &mut std::io::sink());
            return (bytes, true);
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    (bytes, false)
}

/// Extract hook fields from a decoded payload. `capped` marks input
/// that was cut at the read cap — a failed parse then falls back to
/// recovering whichever complete string fields survived.
pub(super) fn parse_hook_payload(raw: &str, capped: bool) -> HookStdinFields {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(raw) else {
        return extract_fields_from_truncated(raw, capped);
    };

    let prompt = json
        .get("prompt")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    let tool_name = json
        .get("tool_name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    // PostToolUse: tool_response has { success, output, error }
    let tool_result = json
        .get("tool_response")
        .and_then(|v| {
            v.get("output")
                .and_then(|o| o.as_str())
                .map(|s| s.to_string())
                .or_else(|| {
                    v.get("error")
                        .and_then(|e| e.as_str())
                        .map(|s| s.to_string())
                })
        })
        .or_else(|| {
            // Copilot's snake_case payload sends `tool_result` as an
            // object ({resultType, content/output}); accept a bare
            // string too.
            json.get("tool_result").and_then(|v| {
                v.as_str().map(|s| s.to_string()).or_else(|| {
                    v.get("output")
                        .or_else(|| v.get("content"))
                        .and_then(|c| c.as_str())
                        .map(|s| s.to_string())
                })
            })
        })
        .or_else(|| {
            // Cursor sends `tool_output` — a JSON-stringified string.
            json.get("tool_output")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });

    // file_save: extract from tool_input.file_path (edit/write tools)
    let file_path = json
        .get("tool_input")
        .and_then(|v| v.get("file_path"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| {
            json.get("file_path")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
        });

    let hook_event_name = json
        .get("hook_event_name")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    HookStdinFields {
        prompt,
        tool_name,
        tool_result,
        file_path,
        hook_event_name,
    }
}

/// Recover fields from a stdin payload cut at the size cap. The tail
/// — usually `tool_response.output` — ends mid-string, so a full
/// parse fails. Scan for complete JSON string tokens and decode them
/// through serde so escapes unmarshal correctly. Fields that didn't
/// survive whole return None; the event still records prompt, tool
/// name, and file path instead of dropping entirely.
fn extract_fields_from_truncated(raw: &str, capped: bool) -> HookStdinFields {
    if !capped {
        return HookStdinFields::default();
    }
    let prompt = scan_json_string_field(raw, "prompt");
    let tool_name = scan_json_string_field(raw, "tool_name");
    let tool_result = scan_json_string_field(raw, "output")
        .or_else(|| scan_json_string_field(raw, "error"))
        .or_else(|| scan_json_string_field(raw, "content"))
        .or_else(|| scan_json_string_field(raw, "tool_result"))
        .or_else(|| scan_json_string_field(raw, "tool_output"));
    let file_path = raw
        .find("\"tool_input\"")
        .and_then(|anchor| scan_json_string_field(&raw[anchor..], "file_path"))
        .or_else(|| scan_json_string_field(raw, "file_path"));
    let hook_event_name = scan_json_string_field(raw, "hook_event_name");
    HookStdinFields {
        prompt,
        tool_name,
        tool_result,
        file_path,
        hook_event_name,
    }
}

/// Find `"key": "..."` and return the decoded string value, skipping
/// key occurrences whose value is missing, non-string, or truncated.
fn scan_json_string_field(raw: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    for (idx, _) in raw.match_indices(&needle) {
        let after = raw[idx + needle.len()..].trim_start();
        let Some(after) = after.strip_prefix(':').map(str::trim_start) else {
            continue;
        };
        if !after.starts_with('"') {
            continue;
        }
        let mut escaped = false;
        for (i, c) in after[1..].char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                return serde_json::from_str::<String>(&after[..i + 2]).ok();
            }
        }
    }
    None
}
