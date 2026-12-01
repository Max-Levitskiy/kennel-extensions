// Pure decision logic: what to ask Fellow, and which events its answers
// produce. No host calls here, so all of it is unit-tested natively.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use crate::time::{format_iso, parse_iso};

pub const AI_NOTES_READY: &str = "ai_notes_ready";
pub const TRANSCRIPT_READY: &str = "transcript_ready";
pub const ACTION_ITEM_ASSIGNED: &str = "action_item_assigned";
pub const NOTE_UPDATED: &str = "note_updated";

// Lists look back at most this far, however old the baseline is.
pub const MAX_LOOKBACK_SECS: u64 = 2 * 24 * 3600;
// A note is announced once it has been left alone this long.
pub const NOTE_QUIET_SECS: u64 = 10 * 60;
// A recording that never gets AI notes or a transcript stops being probed.
pub const PENDING_GIVE_UP_SECS: u64 = 24 * 3600;
// Kept a little longer than the lookback, so a recording still inside the
// list window is never re-added after it was settled.
pub const PENDING_FORGET_SECS: u64 = 3 * 24 * 3600;
pub const PROBES_PER_TICK: usize = 3;
pub const PAGE_SIZE: u32 = 20;

#[derive(Debug, Clone, PartialEq)]
pub struct Emit {
    pub event: &'static str,
    // kenneld dedups ids per extension, across event types, so every id
    // carries its kind.
    pub id: String,
    pub payload: Value,
}

pub fn window_start(baseline: u64, now: u64) -> u64 {
    baseline.max(now.saturating_sub(MAX_LOOKBACK_SECS))
}

pub fn notes_body(since: u64) -> String {
    json!({"pagination": {"page_size": PAGE_SIZE}, "filters": {"updated_at_start": format_iso(since)}}).to_string()
}

pub fn recordings_body(since: u64) -> String {
    json!({"pagination": {"page_size": PAGE_SIZE}, "filters": {"created_at_start": format_iso(since)}}).to_string()
}

pub fn action_items_body() -> String {
    json!({
        "pagination": {"page_size": PAGE_SIZE},
        "filters": {"scope": "assigned_to_me", "completed": false},
        "order_by": "created_at_desc",
    })
    .to_string()
}

// `{ "<key>": { "page_info": …, "data": [ … ] } }` -> the rows.
pub fn rows<'a>(response: &'a Value, key: &str) -> Result<&'a Vec<Value>, String> {
    response
        .get(key)
        .and_then(|page| page.get("data"))
        .and_then(Value::as_array)
        .ok_or_else(|| format!("unexpected response shape: no {key}.data"))
}

fn text(row: &Value, field: &str) -> String {
    row.get(field).and_then(Value::as_str).unwrap_or("").to_string()
}

fn field(row: &Value, field: &str) -> Value {
    row.get(field).cloned().unwrap_or(Value::Null)
}

fn time_of(row: &Value, name: &str) -> Option<u64> {
    row.get(name).and_then(Value::as_str).and_then(parse_iso)
}

pub fn action_item_events(response: &Value, baseline: u64) -> Result<Vec<Emit>, String> {
    Ok(rows(response, "action_items")?
        .iter()
        .filter(|row| !text(row, "id").is_empty())
        .filter(|row| text(row, "status") != "Done" && text(row, "status") != "Archived")
        .filter(|row| time_of(row, "created_at").is_some_and(|t| t > baseline))
        .map(|row| Emit {
            event: ACTION_ITEM_ASSIGNED,
            id: format!("action_item/{}", text(row, "id")),
            payload: json!({
                "action_item_id": text(row, "id"),
                "text": field(row, "text"),
                "due_date": field(row, "due_date"),
                "note_id": field(row, "note_id"),
                "created_at": field(row, "created_at"),
            }),
        })
        .collect())
}

// One event per note version, once that version has been quiet for
// NOTE_QUIET_SECS. A note still being typed into is picked up on a later tick.
pub fn note_events(response: &Value, baseline: u64, now: u64) -> Result<Vec<Emit>, String> {
    Ok(rows(response, "notes")?
        .iter()
        .filter(|row| !text(row, "id").is_empty())
        .filter(|row| time_of(row, "updated_at").is_some_and(|t| t > baseline && t + NOTE_QUIET_SECS <= now))
        .map(|row| Emit {
            event: NOTE_UPDATED,
            id: format!("{}@{}", text(row, "id"), text(row, "updated_at")),
            payload: json!({
                "note_id": text(row, "id"),
                "title": field(row, "title"),
                "updated_at": field(row, "updated_at"),
                "event_start": field(row, "event_start"),
                "event_guid": field(row, "event_guid"),
            }),
        })
        .collect())
}

// A recording that appeared after a baseline and whose AI notes or transcript
// haven't been seen yet. Kept in state between ticks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    pub payload: Value,
    pub first_seen: u64,
    pub ai_done: bool,
    pub tx_done: bool,
}

// `ai_baseline` / `tx_baseline` are None while that event isn't connected (or
// was connected only this tick).
pub fn track_recordings(pending: &mut Vec<Pending>, response: &Value, ai_baseline: Option<u64>, tx_baseline: Option<u64>, now: u64) -> Result<(), String> {
    for row in rows(response, "recordings")? {
        let id = text(row, "id");
        if id.is_empty() || pending.iter().any(|p| p.id == id) {
            continue;
        }
        let Some(created) = time_of(row, "created_at") else { continue };
        let ai_needed = ai_baseline.is_some_and(|b| created > b);
        let tx_needed = tx_baseline.is_some_and(|b| created > b);
        if !ai_needed && !tx_needed {
            continue;
        }
        pending.push(Pending {
            payload: json!({
                "recording_id": id,
                "note_id": field(row, "note_id"),
                "title": field(row, "title"),
                "started_at": field(row, "started_at"),
                "ended_at": field(row, "ended_at"),
                "event_guid": field(row, "event_guid"),
            }),
            id,
            first_seen: now,
            ai_done: !ai_needed,
            tx_done: !tx_needed,
        });
    }
    Ok(())
}

// Indices of the recordings to probe this tick, oldest first.
pub fn due_for_probe(pending: &[Pending], now: u64) -> Vec<usize> {
    let mut due: Vec<usize> = (0..pending.len())
        .filter(|&i| !(pending[i].ai_done && pending[i].tx_done) && now.saturating_sub(pending[i].first_seen) < PENDING_GIVE_UP_SECS)
        .collect();
    due.sort_by_key(|&i| pending[i].first_seen);
    due.truncate(PROBES_PER_TICK);
    due
}

// Records what a probe found. An event that is no longer connected is marked
// done without being emitted.
pub fn apply_probe(p: &mut Pending, ai_ready: bool, tx_ready: bool, ai_wanted: bool, tx_wanted: bool) -> Vec<Emit> {
    let mut out = Vec::new();
    if !p.ai_done && ai_ready {
        p.ai_done = true;
        if ai_wanted {
            out.push(Emit { event: AI_NOTES_READY, id: format!("{}/ai_notes", p.id), payload: p.payload.clone() });
        }
    }
    if !p.tx_done && tx_ready {
        p.tx_done = true;
        if tx_wanted {
            out.push(Emit { event: TRANSCRIPT_READY, id: format!("{}/transcript", p.id), payload: p.payload.clone() });
        }
    }
    out
}

pub fn prune(pending: &mut Vec<Pending>, now: u64) {
    pending.retain(|p| now.saturating_sub(p.first_seen) < PENDING_FORGET_SECS);
}

// The probe script prints "<ai> <transcript>" as 0/1 flags.
pub fn parse_probe(stdout: &str) -> Option<(bool, bool)> {
    let mut it = stdout.split_whitespace();
    let flag = |s: Option<&str>| match s? { "1" => Some(true), "0" => Some(false), _ => None };
    Some((flag(it.next())?, flag(it.next())?))
}

pub fn valid_subdomain(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

// curl was told to append "\n<status>" after the body.
pub fn split_status(stdout: &str) -> Result<(&str, u16), String> {
    let (body, code) = stdout.rsplit_once('\n').ok_or("no HTTP status in curl output")?;
    let code: u16 = code.trim().parse().map_err(|_| format!("bad HTTP status {code:?}"))?;
    Ok((body, code))
}

pub fn http_error(path: &str, code: u16, body: &str) -> String {
    match code {
        401 | 403 => format!("Fellow rejected the API key ({code} on {path})"),
        404 if body.trim_start().starts_with('<') => format!("404 on {path}: the Fellow subdomain looks wrong"),
        _ => {
            let snippet: String = body.chars().take(120).collect();
            format!("HTTP {code} on {path}: {snippet}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_764_590_000; // 2025-12-01T11:53:20Z
    const BASE: u64 = 1_764_580_000; // 2025-12-01T09:06:40Z

    #[test]
    fn window_never_reaches_past_two_days() {
        assert_eq!(window_start(BASE, NOW), BASE);
        assert_eq!(window_start(0, NOW), NOW - MAX_LOOKBACK_SECS);
    }

    #[test]
    fn bodies_nest_page_size_under_pagination() {
        let v: Value = serde_json::from_str(&notes_body(0)).unwrap();
        assert_eq!(v["pagination"]["page_size"], 20);
        assert_eq!(v["filters"]["updated_at_start"], "1970-01-01T00:00:00Z");
        let v: Value = serde_json::from_str(&action_items_body()).unwrap();
        assert_eq!(v["filters"]["scope"], "assigned_to_me");
        assert_eq!(v["filters"]["completed"], false);
    }

    #[test]
    fn action_items_after_the_baseline_become_events() {
        let resp = json!({"action_items": {"data": [
            {"id": "a1", "text": "new", "status": "Incomplete", "created_at": "2025-12-01T10:00:00Z", "due_date": null, "note_id": "n1"},
            {"id": "a2", "text": "old", "status": "Incomplete", "created_at": "2025-12-01T08:00:00Z"},
            {"id": "a3", "text": "done", "status": "Done", "created_at": "2025-12-01T10:00:00Z"},
        ]}});
        let events = action_item_events(&resp, BASE).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, "action_item/a1");
        assert_eq!(events[0].payload["text"], "new");
        assert_eq!(events[0].payload["note_id"], "n1");
    }

    #[test]
    fn a_response_without_the_envelope_is_an_error() {
        assert!(action_item_events(&json!({"error": "x"}), BASE).is_err());
    }

    #[test]
    fn notes_wait_until_they_have_been_quiet() {
        let resp = json!({"notes": {"data": [
            {"id": "n1", "title": "settled", "updated_at": "2025-12-01T11:00:00Z"},
            {"id": "n2", "title": "being edited", "updated_at": "2025-12-01T11:50:00Z"},
            {"id": "n3", "title": "before baseline", "updated_at": "2025-12-01T09:00:00Z"},
        ]}});
        let events = note_events(&resp, BASE, NOW).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, "n1@2025-12-01T11:00:00Z");
        assert_eq!(events[0].event, NOTE_UPDATED);
    }

    fn recordings() -> Value {
        json!({"recordings": {"data": [
            {"id": "r1", "title": "Sync", "note_id": "n1", "created_at": "2025-12-01T10:00:00Z", "started_at": "a", "ended_at": "b", "event_guid": "g"},
            {"id": "r0", "title": "Old", "created_at": "2025-12-01T08:00:00Z"},
        ]}})
    }

    #[test]
    fn only_recordings_after_a_baseline_are_tracked_once() {
        let mut pending = Vec::new();
        track_recordings(&mut pending, &recordings(), Some(BASE), None, NOW).unwrap();
        track_recordings(&mut pending, &recordings(), Some(BASE), None, NOW + 120).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "r1");
        assert!(!pending[0].ai_done);
        assert!(pending[0].tx_done, "transcripts aren't connected, so nothing to wait for");
        assert_eq!(pending[0].payload["recording_id"], "r1");
        assert_eq!(pending[0].payload["note_id"], "n1");
    }

    #[test]
    fn nothing_is_tracked_while_no_recording_event_is_connected() {
        let mut pending = Vec::new();
        track_recordings(&mut pending, &recordings(), None, None, NOW).unwrap();
        assert!(pending.is_empty());
    }

    #[test]
    fn a_probe_emits_each_ready_event_once() {
        let mut pending = Vec::new();
        track_recordings(&mut pending, &recordings(), Some(BASE), Some(BASE), NOW).unwrap();
        let p = &mut pending[0];
        assert!(apply_probe(p, false, false, true, true).is_empty());
        let first = apply_probe(p, true, false, true, true);
        assert_eq!(first.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), vec!["r1/ai_notes"]);
        let second = apply_probe(p, true, true, true, true);
        assert_eq!(second.iter().map(|e| (e.event, e.id.as_str())).collect::<Vec<_>>(), vec![(TRANSCRIPT_READY, "r1/transcript")]);
        assert!(p.ai_done && p.tx_done);
    }

    #[test]
    fn a_disconnected_event_is_settled_silently() {
        let mut pending = Vec::new();
        track_recordings(&mut pending, &recordings(), Some(BASE), None, NOW).unwrap();
        assert!(apply_probe(&mut pending[0], true, true, false, false).is_empty());
        assert!(pending[0].ai_done);
    }

    #[test]
    fn probing_is_capped_oldest_first_and_gives_up_after_a_day() {
        let mk = |id: &str, first_seen: u64| Pending { id: id.into(), payload: Value::Null, first_seen, ai_done: false, tx_done: true };
        let pending = vec![mk("new", NOW), mk("expired", NOW - PENDING_GIVE_UP_SECS), mk("a", NOW - 30), mk("b", NOW - 20), mk("c", NOW - 10)];
        let due: Vec<&str> = due_for_probe(&pending, NOW).into_iter().map(|i| pending[i].id.as_str()).collect();
        assert_eq!(due, vec!["a", "b", "c"]);
    }

    #[test]
    fn old_entries_are_forgotten() {
        let mut pending = vec![Pending { id: "x".into(), payload: Value::Null, first_seen: NOW - PENDING_FORGET_SECS, ai_done: true, tx_done: true }];
        prune(&mut pending, NOW);
        assert!(pending.is_empty());
    }

    #[test]
    fn parses_probe_flags() {
        assert_eq!(parse_probe("1 0\n"), Some((true, false)));
        assert_eq!(parse_probe("0 1"), Some((false, true)));
        assert_eq!(parse_probe("http 500"), None);
    }

    #[test]
    fn subdomain_validation() {
        assert!(valid_subdomain("acme-co2"));
        assert!(!valid_subdomain("acme.evil.com"));
        assert!(!valid_subdomain("Acme"));
        assert!(!valid_subdomain(""));
    }

    #[test]
    fn splits_the_status_curl_appends() {
        assert_eq!(split_status("{\"a\":1}\n200").unwrap(), ("{\"a\":1}", 200));
        assert!(split_status("garbage").is_err());
    }

    #[test]
    fn explains_common_http_errors() {
        assert!(http_error("/notes", 401, "").contains("API key"));
        assert!(http_error("/notes", 404, "<html>").contains("subdomain"));
    }
}
