mod fellow;
mod time;

use fellow::*;
use kennel_guest_sdk::{host_emit, host_event_wanted, host_log, host_now_unix_secs, host_spawn, host_state_get, host_state_set, kennel_extension, EventType, Manifest, Status};
use serde_json::Value;

const KEYCHAIN_SERVICE: &str = "kennel.fellow-watcher";
const SETUP_HINT: &str = "Fellow credentials are missing. Run: security add-generic-password -U -s kennel.fellow-watcher -a subdomain -w <your-workspace-subdomain> && security add-generic-password -U -s kennel.fellow-watcher -a api-key -w (it prompts for the key)";
// The probe script exits with this when the API key isn't in the Keychain.
const NO_KEY_EXIT: i32 = 44;

// The key goes to curl on stdin (`-H @-`), never in argv, where any process
// could read it. URL and body are positional arguments, never interpolated.
const LIST_SCRIPT: &str = r#"key=$(/usr/bin/security find-generic-password -s kennel.fellow-watcher -a api-key -w 2>/dev/null) || exit 44
printf 'X-API-KEY: %s\n' "$key" | /usr/bin/curl -sS --max-time 6 -H @- -H 'Content-Type: application/json' -X POST --data "$2" -w '\n%{http_code}' "$1""#;

// Fetches one recording to a temp file and reports only whether its AI notes
// and transcript are non-empty: the body (a full transcript) would overflow
// the 64 KiB a spawn can return.
const PROBE_SCRIPT: &str = r#"key=$(/usr/bin/security find-generic-password -s kennel.fellow-watcher -a api-key -w 2>/dev/null) || exit 44
tmp=$(/usr/bin/mktemp) || exit 1
trap '/bin/rm -f "$tmp"' EXIT
code=$(printf 'X-API-KEY: %s\n' "$key" | /usr/bin/curl -sS --max-time 6 -H @- -o "$tmp" -w '%{http_code}' "$1") || exit 1
[ "$code" = 200 ] || { echo "HTTP $code"; exit 1; }
flat=$(/usr/bin/tr -d ' \t\r\n' < "$tmp")
ai=0; tx=0
case "$flat" in *'"ai_notes":[{'*) ai=1 ;; esac
case "$flat" in *'"speech_segments":[{'*) tx=1 ;; esac
echo "$ai $tx""#;

const RECORDING_EXAMPLE: &str = r#"{"recording_id": "rec_123", "note_id": "note_456", "title": "Weekly sync", "started_at": "2026-12-01T09:00:00Z", "ended_at": "2026-12-01T09:30:00Z", "event_guid": "abc123_20261201T090000Z"}"#;

fn my_manifest() -> Manifest {
    Manifest {
        name: "fellow-watcher",
        version: "0.1.0",
        description: "Watches Fellow for AI notes, transcripts, notes and action items, and emits an event for each one you connected",
        interval_secs: 120,
        capabilities: vec!["spawn", "state", "emit", "log"],
        events: vec![
            EventType { name: AI_NOTES_READY, description: "A recording's AI notes (summary, decisions, action items) became available", example_payload: RECORDING_EXAMPLE },
            EventType { name: TRANSCRIPT_READY, description: "A recording's transcript became available", example_payload: RECORDING_EXAMPLE },
            EventType {
                name: ACTION_ITEM_ASSIGNED,
                description: "A new open action item was assigned to you",
                example_payload: r#"{"action_item_id": "ai_789", "text": "Send the pricing draft to Anna", "due_date": "2026-12-05", "note_id": "note_456", "created_at": "2026-12-01T09:31:00Z"}"#,
            },
            EventType {
                name: NOTE_UPDATED,
                description: "A note was created or edited and has not changed for 10 minutes",
                example_payload: r#"{"note_id": "note_456", "title": "Weekly sync", "updated_at": "2026-12-01T09:45:00Z", "event_start": "2026-12-01T09:00:00Z", "event_guid": "abc123_20261201T090000Z"}"#,
            },
        ],
        ..Default::default()
    }
}

// Some(baseline) when `event` is connected and was already connected before
// this tick. Connecting sets the baseline to now, so only things that happen
// afterwards fire; disconnecting forgets it.
fn baseline(event: &str, now: u64) -> Option<u64> {
    let key = format!("baseline_{event}");
    if !host_event_wanted(event) {
        host_state_set(&key, "");
        return None;
    }
    match host_state_get(&key).parse::<u64>() {
        Ok(b) => Some(b),
        Err(_) => {
            host_state_set(&key, &now.to_string());
            host_log("info", &format!("{event} connected; watching from now on"));
            None
        }
    }
}

struct Fellow {
    base: String,
}

impl Fellow {
    fn from_keychain() -> Result<Fellow, String> {
        let r = host_spawn("/usr/bin/security", &["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", "subdomain", "-w"]);
        let subdomain = r.stdout.trim();
        if r.exit_code != 0 || subdomain.is_empty() {
            return Err(SETUP_HINT.into());
        }
        if !valid_subdomain(subdomain) {
            return Err(format!("the Keychain subdomain {subdomain:?} isn't a Fellow workspace subdomain ([a-z0-9-])"));
        }
        Ok(Fellow { base: format!("https://{subdomain}.fellow.app/api/v1") })
    }

    fn list(&self, path: &str, body: &str) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let r = host_spawn("/bin/sh", &["-c", LIST_SCRIPT, "sh", &url, body]);
        match r.exit_code {
            0 => {}
            NO_KEY_EXIT => return Err(SETUP_HINT.into()),
            -1 => return Err(format!("{path}: timed out or output too large")),
            code => return Err(format!("{path}: curl exited {code}: {}", r.stderr.trim())),
        }
        let (body, code) = split_status(&r.stdout)?;
        if code != 200 {
            return Err(http_error(path, code, body));
        }
        serde_json::from_str(body).map_err(|e| format!("{path}: response is not JSON: {e}"))
    }

    // (ai notes ready, transcript ready)
    fn probe(&self, recording_id: &str) -> Result<(bool, bool), String> {
        let id: String = recording_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
        let url = format!("{}/recording/{id}", self.base);
        let r = host_spawn("/bin/sh", &["-c", PROBE_SCRIPT, "sh", &url]);
        if r.exit_code == NO_KEY_EXIT {
            return Err(SETUP_HINT.into());
        }
        if r.exit_code != 0 {
            return Err(format!("recording {id}: {} {}", r.stdout.trim(), r.stderr.trim()));
        }
        parse_probe(&r.stdout).ok_or_else(|| format!("recording {id}: unexpected probe output {:?}", r.stdout.trim()))
    }
}

fn emit_all(events: Vec<Emit>) {
    for e in events {
        host_emit(e.event, &e.id, &e.payload.to_string());
    }
}

fn my_check() -> Status {
    let now = host_now_unix_secs();
    let ai_wanted = host_event_wanted(AI_NOTES_READY);
    let tx_wanted = host_event_wanted(TRANSCRIPT_READY);
    let any_wanted = ai_wanted || tx_wanted || host_event_wanted(ACTION_ITEM_ASSIGNED) || host_event_wanted(NOTE_UPDATED);
    let (b_ai, b_tx, b_items, b_notes) = (baseline(AI_NOTES_READY, now), baseline(TRANSCRIPT_READY, now), baseline(ACTION_ITEM_ASSIGNED, now), baseline(NOTE_UPDATED, now));
    if !any_wanted {
        return Status::Healthy;
    }
    let fellow = match Fellow::from_keychain() {
        Ok(f) => f,
        Err(e) => return Status::Unhealthy(e),
    };

    let mut errors: Vec<String> = Vec::new();
    if let Some(b) = b_items {
        match fellow.list("/action_items", &action_items_body()).and_then(|v| action_item_events(&v, b)) {
            Ok(events) => emit_all(events),
            Err(e) => errors.push(e),
        }
    }
    if let Some(b) = b_notes {
        match fellow.list("/notes", &notes_body(window_start(b, now))).and_then(|v| note_events(&v, b, now)) {
            Ok(events) => emit_all(events),
            Err(e) => errors.push(e),
        }
    }

    let mut pending: Vec<Pending> = serde_json::from_str(&host_state_get("pending_recordings")).unwrap_or_default();
    if let Some(earliest) = [b_ai, b_tx].into_iter().flatten().min() {
        let listed = fellow.list("/recordings", &recordings_body(window_start(earliest, now)));
        if let Err(e) = listed.and_then(|v| track_recordings(&mut pending, &v, b_ai, b_tx, now)) {
            errors.push(e);
        }
    }
    for i in due_for_probe(&pending, now) {
        match fellow.probe(&pending[i].id) {
            Ok((ai, tx)) => emit_all(apply_probe(&mut pending[i], ai, tx, ai_wanted, tx_wanted)),
            Err(e) => errors.push(e),
        }
    }
    prune(&mut pending, now);
    host_state_set("pending_recordings", &serde_json::to_string(&pending).unwrap_or_else(|_| "[]".into()));

    if errors.is_empty() {
        Status::Healthy
    } else {
        Status::Unhealthy(errors.join("; "))
    }
}

fn my_fix() {}

kennel_extension!(my_manifest, my_check, my_fix);
