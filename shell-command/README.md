# shell-command

The general-purpose "then": its one action, `run`, runs a shell command line of yours when a connected event arrives. kenneld runs the command in your login shell under the connection's `timeout_secs`. The event payload arrives as JSON on stdin, and `KENNEL_EXTENSION`, `KENNEL_EVENT`, `KENNEL_EVENT_ID` and `KENNEL_CONNECTION` are set. See [Connections](https://github.com/Max-Levitskiy/kennel/blob/main/docs/usage.md#connections-when-this-happens-do-that).

Enabling it grants `run_command`. Only connections you create can make it run anything.

```bash
SOCK="$HOME/Library/Application Support/kennel/control.sock"
echo '{"PutConnection":{"connection":{"when":{"extension":"fellow-watcher","event":"ai_notes_ready"},"then":{"extension":"shell-command","action":"run","params":{"command":"jq -r .title >> ~/meetings.txt"}}}}}' | nc -U -w 2 "$SOCK"
```

## kennel-orca-claude: an autonomous Claude Code run per event

[`bin/kennel-orca-claude`](bin/kennel-orca-claude) starts Claude Code in an [Orca](https://github.com/stablyai/orca) workspace with a skill, hands it the event payload, waits until Claude has finished and closes the terminal. Copy it onto your `PATH` (e.g. `~/.local/bin`), register the folder with Orca, and connect:

```bash
orca repo add --path ~/git/notes   # add --kind folder if it is not a git repo
echo '{"PutConnection":{"connection":{"timeout_secs":2400,"when":{"extension":"fellow-watcher","event":"transcript_ready"},"then":{"extension":"shell-command","action":"run","params":{"command":"kennel-orca-claude --folder ~/git/notes --skill meeting-recap --timeout-min 35"}}}}}' | nc -U -w 2 "$SOCK"
```

| Option | Meaning |
|---|---|
| `--folder DIR` | Orca workspace to run in (required) |
| `--skill NAME` | skill to invoke, as `/NAME` |
| `--prompt TEXT` | extra instructions after the skill, or instead of it |
| `--timeout-min N` | give up after N minutes (default 30). Keep the connection's `timeout_secs` above it. |
| `--keep-open` | leave the Orca terminal open afterwards |
| `--model ID` | passed to `claude --model` |

How it works:

- The payload is saved to `~/.cache/kennel/orca-claude/<time>-<event id>/payload.json`, and the prompt tells Claude to read it. Nothing from the payload is put on a command line.
- Claude runs with `--permission-mode bypassPermissions`, because nobody is there to approve tools. Choose the folder and skill with that in mind.
- "Finished" comes from Claude's own hooks, passed with `--settings`. A `Stop` hook leaves a marker and a `PreToolUse` hook clears it, so the run ends once Claude has stopped and stayed stopped for 30 s. Orca's `tui-idle` wait can't be used for this, because it also fires while Claude is starting up.
- The session's last screen is printed, so it ends up in the kennel run's output (`"ListRuns"`). Exit status: 0 when Claude finished, 1 on a launch error, 2 on timeout.
