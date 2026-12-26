//! Extracted from the former monolithic `llama.rs`. Behavior-preserving split.
use std::collections::BTreeSet;

use serde_json::Value;

use super::speculative::speculative_config;
use super::{LlmSlotInfo, LlmStats, SlotCounter};

/// Parse a `/slots` array into per-slot counters and the displayed context
/// pair.
///
/// Context **occupancy** (`context_used`) is taken only from a slot's direct
/// `n_prompt_tokens` field, which both llama.cpp and newer Strata report as the
/// slot's context in use (Strata keeps it after a request ends; its front-end
/// meter divides it by `n_ctx`). It is never derived from the progress counters
/// (`n_prompt_tokens_processed` / decoded) — that would present request
/// processing progress as if it were KV occupancy. A present `n_prompt_tokens`
/// is authoritative, **including a real `0`**; an absent one leaves occupancy
/// unknown (`None`), never a fabricated zero. The progress counters are still
/// collected for the REQUEST row and live throughput; conversely
/// `n_prompt_tokens` is never used as request progress.
pub(super) fn apply_slots_json(
    stats: &mut LlmStats,
    value: &Value,
) -> Result<Vec<SlotCounter>, String> {
    let slots = value
        .as_array()
        .ok_or_else(|| "/slots response is not an array".to_string())?;

    let mut ids = BTreeSet::new();
    for id in slots
        .iter()
        .filter_map(|slot| slot.get("id").and_then(Value::as_u64))
    {
        if !ids.insert(id) {
            return Err("/slots returned duplicate slot IDs".to_string());
        }
    }

    stats.slots_available = true;
    stats.slots_error.clear();
    stats.slot_count = slots.len() as u64;

    // The context pair (used, size) and the slot ID it belongs to are always
    // read from a single slot: the most-used busy slot, or the most-used slot
    // overall when no slot is busy. Taking max(used) and max(n_ctx)
    // independently would mix values from different slots once slot
    // capacities differ.
    let mut best_busy: Option<(u64, u64, Option<u64>)> = None;
    let mut best_any: Option<(u64, u64, Option<u64>)> = None;
    // Carries (n_ctx, slot id) for the size/id when no slot reports a usable
    // occupancy, so the pair still has a real capacity while the used count
    // stays unknown.
    let mut fallback_busy: Option<(u64, Option<u64>)> = None;
    let mut fallback_any: Option<(u64, Option<u64>)> = None;
    let mut busy = 0u64;
    let mut unknown = 0u64;
    let mut request_prompt_tokens: Option<u64> = None;
    let mut request_generated_tokens: Option<u64> = None;
    // A busy slot that lacks a counter makes that total incomplete, not a
    // smaller number: the aggregate must then be unavailable rather than a
    // silent partial sum.
    let mut request_prompt_complete = true;
    let mut request_generated_complete = true;
    let mut counters = Vec::with_capacity(slots.len());
    let mut overview = Vec::with_capacity(slots.len());

    for slot in slots.iter() {
        let n_ctx = slot.get("n_ctx").and_then(Value::as_u64).unwrap_or(0);
        // The slot's own identity from /slots. Absent in older responses —
        // kept as None rather than guessed.
        let slot_id = slot.get("id").and_then(Value::as_u64);

        let processing = slot.get("is_processing").and_then(Value::as_bool);
        let is_processing = processing == Some(true);
        if processing.is_none() {
            unknown += 1;
        }
        if is_processing {
            busy += 1;
        }

        let slot_spec = speculative_config(slot);
        if slot_spec.enabled.unwrap_or(false) || slot_spec.n_max.is_some_and(|value| value > 0) {
            stats.spec_enabled = true;
        }
        stats.spec_is_mtp |= slot_spec.is_mtp;
        if let Some(n_max) = slot_spec.n_max.filter(|value| *value > 0) {
            stats.spec_n_max = Some(stats.spec_n_max.map_or(n_max, |current| current.max(n_max)));
        }

        let prompt_tokens = if stats.backend == crate::domain::ServerBackend::Basalt {
            // Basalt supplies the logical context during decode and the retained
            // context at idle. During prefill it can report the full planned
            // prompt while only a prefix is processed.
            match (processing, slot.get("state").and_then(Value::as_str)) {
                (Some(true), Some("decoding")) | (Some(false), Some("idle")) => {
                    slot.get("ctx_used").and_then(Value::as_u64)
                }
                _ => None,
            }
        } else {
            slot.get("n_prompt_tokens").and_then(Value::as_u64)
        };
        // Request prompt progress comes only from the explicit
        // `n_prompt_tokens_processed` counter. `n_prompt_tokens` is the slot's
        // context occupancy (CTX) — newer Strata reports only that field and
        // keeps it after a request ends — so it must never stand in for
        // progress: the REQUEST row and the per-slot prefill delta would then
        // repeat the CTX figure. A slot without the counter leaves progress
        // unknown (`None`, rendered `—`).
        let prompt_processed = slot
            .get("n_prompt_tokens_processed")
            .and_then(Value::as_u64);
        let decoded = slot_decoded_tokens_opt(slot);

        if is_processing {
            // Only a reported count contributes; a busy slot that reports no
            // prompt/decoded count makes that total incomplete (None), not 0.
            match prompt_processed {
                Some(value) => {
                    request_prompt_tokens =
                        Some(request_prompt_tokens.unwrap_or(0).saturating_add(value));
                }
                None => request_prompt_complete = false,
            }
            match decoded {
                Some(value) => {
                    request_generated_tokens =
                        Some(request_generated_tokens.unwrap_or(0).saturating_add(value));
                }
                None => request_generated_complete = false,
            }
        }

        // `n_prompt_tokens` is the slot's direct context figure in both
        // llama.cpp and newer Strata, so it is used verbatim (a real `0`
        // included). It is deliberately NOT derived from the progress counters
        // (`n_prompt_tokens_processed` / decoded): those measure request
        // progress, not occupied KV, and must not masquerade as occupancy. A
        // slot that reports no `n_prompt_tokens` leaves occupancy unknown
        // (`None`), never a fabricated zero.
        let used_opt = prompt_tokens.filter(|used| n_ctx == 0 || *used <= n_ctx);
        // Only a known occupancy may win the CTX row; an unknown slot can at
        // most supply the capacity/id via `fallback_*`.
        if let Some(used) = used_opt {
            if is_processing && best_busy.is_none_or(|best| used > best.0) {
                best_busy = Some((used, n_ctx, slot_id));
            }
            if best_any.is_none_or(|best| used > best.0) {
                best_any = Some((used, n_ctx, slot_id));
            }
        }
        if is_processing && fallback_busy.is_none_or(|best| n_ctx > best.0) {
            fallback_busy = Some((n_ctx, slot_id));
        }
        if fallback_any.is_none_or(|best| n_ctx > best.0) {
            fallback_any = Some((n_ctx, slot_id));
        }

        counters.push(SlotCounter {
            // Never substitute the array position: a slot without a reported
            // id has no trustworthy identity (see `slot_delta_tps`).
            slot_id,
            task_id: slot.get("id_task").and_then(Value::as_i64),
            processing,
            // Preserve absence per dimension rather than defaulting to 0.
            prompt_processed,
            decoded,
        });
        if let Some(id) = slot_id {
            overview.push(LlmSlotInfo {
                id,
                busy: processing,
                context_used: used_opt,
                context_size: (n_ctx > 0).then_some(n_ctx),
            });
        }
    }

    overview.sort_by_key(|slot| slot.id);

    stats.busy_slots = busy;
    stats.unknown_slots = unknown;
    // A complete sum only when every busy slot reported the counter; otherwise
    // the total is unknown (None), never a silent partial sum.
    stats.request_prompt_tokens = (request_prompt_complete && unknown == 0)
        .then_some(request_prompt_tokens)
        .flatten();
    stats.request_generated_tokens = (request_generated_complete && unknown == 0)
        .then_some(request_generated_tokens)
        .flatten();
    // If a known active slot lacks valid occupancy, do not substitute a
    // retained idle slot's context as though it belonged to the active task.
    let best = if busy > 0 { best_busy } else { best_any };
    let (context_used, context_size, context_slot_id) = match best {
        Some((used, n_ctx, slot_id)) => (Some(used), n_ctx, slot_id),
        None => {
            let (n_ctx, slot_id) = fallback_busy.or(fallback_any).unwrap_or((0, None));
            (None, n_ctx, slot_id)
        }
    };
    stats.context_slot_id = context_slot_id;
    stats.slot_overview = overview;
    // A slot without n_ctx reports 0; keep the /props-seeded (or previous)
    // size instead of shrinking the pair to 0.
    stats.context_size = if context_size > 0 {
        context_size
    } else {
        stats.context_size
    };
    // When the slot did not report n_ctx, also check the existing /props
    // fallback capacity before presenting a complete context pair.
    stats.context_used =
        context_used.filter(|used| stats.context_size == 0 || *used <= stats.context_size);
    Ok(counters)
}

/// Per-slot delta throughput, or `None` when the slots cannot be paired
/// safely.
///
/// Array position is never used as identity. Every current slot must carry a
/// unique `id` that also exists exactly once in the previous sample, and the
/// task must not have switched. If any of that fails — missing ids, duplicate
/// ids, a new/disappeared slot, a task change, or the first sample — the whole
/// slot-delta path abstains and the caller falls back to the aggregated
/// `/metrics` counters, so reordered or changed slots cannot fabricate
/// activity.
/// Verified per-slot prompt/decode deltas as `(prompt_tps, generation_tps)`.
/// Each dimension is `None` when it cannot be derived safely (a missing or
/// reset counter on any paired slot); the two dimensions are independent. Any
/// identity problem (missing/duplicate slot id, disappeared slot, task change)
/// makes both dimensions unavailable, preserving the existing safeguards.
pub(super) fn slot_delta_tps(
    previous: &[SlotCounter],
    current: &[SlotCounter],
    seconds: f64,
) -> (Option<f64>, Option<f64>) {
    let unavailable = (None, None);
    if !seconds.is_finite() || seconds <= 0.0 || current.is_empty() {
        return unavailable;
    }

    if previous.len() != current.len() {
        return unavailable;
    }
    if let ([previous], [current]) = (previous, current) {
        if current.slot_id.is_none()
            || current.slot_id != previous.slot_id
            || !task_ids_match(previous.task_id, current.task_id)
        {
            return unavailable;
        }
        let rate = |now: Option<u64>, before: Option<u64>| {
            Some(now?.checked_sub(before?)? as f64 / seconds)
        };
        return (
            rate(current.prompt_processed, previous.prompt_processed),
            rate(current.decoded, previous.decoded),
        );
    }

    let mut previous_by_id = std::collections::HashMap::with_capacity(previous.len());
    for slot in previous {
        let Some(id) = slot.slot_id else {
            return unavailable;
        };
        if previous_by_id.insert(id, slot).is_some() {
            return unavailable;
        }
    }

    let mut prompt_delta = 0u64;
    let mut decoded_delta = 0u64;
    let mut prompt_known = true;
    let mut decoded_known = true;
    // A dimension must be *reported* by at least one paired slot to be a real
    // measurement. Otherwise an all-`None` pair (e.g. a counter-less `/slots`
    // server such as Strata) would leave `known` true and fabricate `0.0`.
    let mut prompt_reported = false;
    let mut decoded_reported = false;

    for current_slot in current {
        let Some(slot_id) = current_slot.slot_id else {
            return unavailable;
        };
        let Some(previous_slot) = previous_by_id.remove(&slot_id) else {
            return unavailable;
        };
        if !task_ids_match(previous_slot.task_id, current_slot.task_id) {
            return unavailable;
        }

        // A missing counter on both sides is safe to skip only for a slot
        // explicitly idle in both samples. An active or unknown slot could
        // contribute unmeasured work to this dimension.
        let idle =
            current_slot.processing == Some(false) && previous_slot.processing == Some(false);
        match (
            current_slot.prompt_processed,
            previous_slot.prompt_processed,
        ) {
            (Some(now), Some(before)) if now >= before => {
                prompt_delta = prompt_delta.saturating_add(now - before);
                prompt_reported = true;
            }
            (None, None) if idle => {}
            _ => prompt_known = false,
        }
        match (current_slot.decoded, previous_slot.decoded) {
            (Some(now), Some(before)) if now >= before => {
                decoded_delta = decoded_delta.saturating_add(now - before);
                decoded_reported = true;
            }
            (None, None) if idle => {}
            _ => decoded_known = false,
        }
    }

    (
        (prompt_known && prompt_reported).then(|| prompt_delta as f64 / seconds),
        (decoded_known && decoded_reported).then(|| decoded_delta as f64 / seconds),
    )
}

/// Decode work around a request completion, split for reconciliation with
/// the aggregate `tokens_predicted_total` counter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct CompletionSplit {
    /// Decoded tokens that the previous sample already showed for slots whose
    /// request has since finished. llama.cpp adds a request's whole decode
    /// count to the aggregate counter only when it finishes, so this part of
    /// the next aggregate jump was already reported live.
    pub finished_before: u64,
    /// Decode progress of slots that are still (or newly) busy, measured from
    /// their own counters over the same interval.
    pub continuing: u64,
}

/// Split the decode work between two `/slots` samples into requests that
/// finished and slots that keep (or start) decoding. `None` when a slot
/// cannot be paired by id or a busy slot reports no decode counter: the
/// caller then keeps the plain aggregate fallback.
pub(super) fn completion_split(
    previous: &[SlotCounter],
    current: &[SlotCounter],
) -> Option<CompletionSplit> {
    let mut previous_by_id = std::collections::HashMap::with_capacity(previous.len());
    for slot in previous {
        if previous_by_id.insert(slot.slot_id?, slot).is_some() {
            return None;
        }
    }

    let mut split = CompletionSplit::default();
    for current_slot in current {
        let busy_now = current_slot.processing == Some(true);
        let previous_slot = previous_by_id.remove(&current_slot.slot_id?);
        match previous_slot.filter(|slot| slot.processing == Some(true)) {
            Some(previous_slot) => {
                let before = previous_slot.decoded?;
                let continuing = busy_now
                    && task_ids_match(previous_slot.task_id, current_slot.task_id)
                    && current_slot.decoded.is_some_and(|now| now >= before);
                if continuing {
                    split.continuing += current_slot.decoded? - before;
                } else {
                    split.finished_before += before;
                    if busy_now {
                        // A new request on the same slot counts from zero.
                        split.continuing += current_slot.decoded?;
                    }
                }
            }
            None if busy_now => split.continuing += current_slot.decoded?,
            None => {}
        }
    }
    // A busy slot that disappeared from the response also finished.
    for slot in previous_by_id.into_values() {
        if slot.processing == Some(true) {
            split.finished_before += slot.decoded?;
        }
    }
    Some(split)
}

/// Live throughput, preferring the verified per-slot delta and otherwise the
/// aggregate `/metrics` counter delta, per dimension. `None` means unavailable
/// — never a fabricated zero.
#[cfg(test)]
pub(super) fn choose_live_throughput(
    slot_live: (Option<f64>, Option<f64>),
    metric_live: (Option<f64>, Option<f64>),
) -> (Option<f64>, Option<f64>) {
    // Per dimension: the verified slot delta wins; otherwise the aggregate
    // metric; otherwise unavailable. Never a fabricated zero.
    let (prompt, generation) = super::LiveRate::from_slots_and_metrics(slot_live, metric_live);
    (prompt.0, generation.0)
}

pub(super) fn task_ids_match(previous: Option<i64>, current: Option<i64>) -> bool {
    match (previous, current) {
        (Some(previous), Some(current)) => previous == current,
        // Both absent: no task id is available (older responses), so slot-id
        // pairing is the best available identity. A one-sided id is a
        // possible task switch and must not be paired.
        (None, None) => true,
        _ => false,
    }
}

pub(super) fn slot_decoded_tokens_opt(slot: &Value) -> Option<u64> {
    match slot.get("next_token") {
        Some(Value::Array(items)) => items
            .first()
            .and_then(|item| item.get("n_decoded"))
            .and_then(Value::as_u64),
        Some(Value::Object(map)) => map.get("n_decoded").and_then(Value::as_u64),
        _ => None,
    }
}
