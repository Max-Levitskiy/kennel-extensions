# fellow-watcher

Polls [Fellow](https://fellow.app) every 2 minutes and emits a kennel event for each new thing it finds. On its own it does nothing; connect one of its events to an action, such as [`shell-command`](../shell-command)'s `run`.

## Setup

Fellow's API needs a paid workspace with the Developer API enabled by an admin. Get a key under **Fellow → User Settings → Developer API**.

kenneld reads the credentials from your login Keychain. The key never appears on a command line:

```bash
security add-generic-password -U -s kennel.fellow-watcher -a subdomain -w acme   # https://acme.fellow.app
security add-generic-password -U -s kennel.fellow-watcher -a api-key -w           # prompts for the key
```

Then install and enable the extension. Until an event is connected it makes no API calls. If the credentials are missing or Fellow rejects them, the extension shows as unhealthy with the reason.

## Events

You choose events by connecting them. An event only fires for things that happen **after** you connect it: connecting it sets a starting point, and nothing older is announced. Disconnecting it forgets that starting point.

| Event | Fires when | Payload |
|---|---|---|
| `ai_notes_ready` | a recording's AI notes (summary, decisions, action items) appear | `recording_id`, `note_id`, `title`, `started_at`, `ended_at`, `event_guid` |
| `transcript_ready` | a recording's transcript appears | same as `ai_notes_ready` |
| `action_item_assigned` | a new open action item is assigned to you | `action_item_id`, `text`, `due_date`, `note_id`, `created_at` |
| `note_updated` | a note is created or edited and then left alone for 10 minutes | `note_id`, `title`, `updated_at`, `event_start`, `event_guid` |

Payloads carry ids, not content: a transcript can be far larger than an event should be. Fetch the content in your action, for example with `curl` and the same Keychain entry, or by handing the ids to an agent that has Fellow access.

How the events are detected:

- **Recordings.** A new recording is checked for AI notes and a transcript on each poll, up to 3 recordings per poll, for at most 24 hours.
- **Notes.** A note fires once per version. It fires again after each later edit, once that edit has also been quiet for 10 minutes.
- **Lookback.** Each poll looks back at most 2 days, so anything that happened while kenneld was down longer than that is not announced.

## Example: run a command when AI notes are ready

```bash
SOCK="$HOME/Library/Application Support/kennel/control.sock"
echo '{"PutConnection":{"connection":{
  "when":{"extension":"fellow-watcher","event":"ai_notes_ready"},
  "then":{"extension":"shell-command","action":"run","params":{"command":"jq -r .title >> ~/meetings.txt"}}
}}}' | tr -d '\n' | nc -U -w 2 "$SOCK"
```

The payload arrives as JSON on the command's stdin.
