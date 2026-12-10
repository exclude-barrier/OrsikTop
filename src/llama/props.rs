//! Extracted from the former monolithic `llama.rs`. Behavior-preserving split.
use serde_json::Value;

use super::{LlmStats, MAX_MODEL_DISPLAY_CHARS};

/// Apply the display-safe text boundary to the free-text error fields of a
/// sample. This is the single place server-influenced error text enters
/// [`LlmStats`], so stripping terminal control characters and bounding the
/// length here covers every consumer (TUI and `orsiktop diag`). URLs were
/// already redacted when the error strings were built.
pub(super) fn sanitize_error_text(stats: &mut LlmStats) {
    stats.error = crate::redact::sanitize_display_text(
        &stats.error,
        crate::redact::MAX_UNTRUSTED_DISPLAY_CHARS,
    );
    stats.slots_error = crate::redact::sanitize_display_text(
        &stats.slots_error,
        crate::redact::MAX_UNTRUSTED_DISPLAY_CHARS,
    );
}

pub(super) fn json_string(value: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        value
            .get(*key)
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    })
}

pub(super) fn json_u64_path(value: &Value, path: &[&str]) -> Option<u64> {
    let mut current = value;
    for key in path {
        current = current.get(*key)?;
    }
    current.as_u64()
}

pub(super) fn model_display_name(value: &str) -> String {
    // The path belongs to the inference host, which may use different separators.
    let name = value
        .rsplit(['/', '\\'])
        .find(|part| !part.is_empty() && *part != ".")
        .unwrap_or(value)
        .trim_end_matches(".gguf");
    crate::redact::sanitize_display_text(strip_split_suffix(name), MAX_MODEL_DISPLAY_CHARS)
}

/// Drop the `-00001-of-00003` suffix of a split GGUF. llama.cpp reports the
/// path of the first shard it was started with; the shard number is not part
/// of the model's name. Anything that is not exactly that shape is kept.
fn strip_split_suffix(name: &str) -> &str {
    let digits = |part: &str| part.len() == 5 && part.bytes().all(|b| b.is_ascii_digit());
    let Some((rest, total)) = name.rsplit_once("-of-") else {
        return name;
    };
    let Some((stem, shard)) = rest.rsplit_once('-') else {
        return name;
    };
    if digits(shard) && digits(total) && !stem.is_empty() {
        stem
    } else {
        name
    }
}
