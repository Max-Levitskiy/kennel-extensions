use kennel_guest_sdk::{kennel_action_extension, ActionOutcome, ActionParam, ActionRequest, ActionType, Manifest, Status};

const COMMAND_PARAM_DESCRIPTION: &str = "Shell command line; the event payload arrives as JSON on stdin; KENNEL_EXTENSION, KENNEL_EVENT, KENNEL_EVENT_ID, KENNEL_CONNECTION are set";

fn my_manifest() -> Manifest {
    Manifest {
        name: "shell-command",
        version: "0.1.0",
        description: "Runs a shell command of yours when a connected event arrives",
        interval_secs: 3600,
        capabilities: vec!["run_command"],
        actions: vec![ActionType {
            name: "run",
            description: "Run a shell command with the event payload as JSON on stdin",
            params: vec![ActionParam { name: "command", description: COMMAND_PARAM_DESCRIPTION, required: true }],
        }],
        ..Default::default()
    }
}

fn my_check() -> Status {
    Status::Healthy
}

fn my_fix() {}

// kenneld runs the command itself (login shell, connection timeout, payload on
// stdin); this extension only says which command.
fn outcome_for(action: &str, command: &str) -> ActionOutcome {
    match action {
        "run" if command.trim().is_empty() => ActionOutcome::Failed("the command param is empty".into()),
        "run" => ActionOutcome::RunCommand { command: command.to_string(), stdin: None },
        other => ActionOutcome::Failed(format!("unknown action: {other}")),
    }
}

fn my_on_action(request: ActionRequest) -> ActionOutcome {
    outcome_for(&request.action, request.param("command"))
}

kennel_action_extension!(my_manifest, my_check, my_fix, my_on_action);

#[cfg(test)]
mod tests {
    use super::*;

    fn json(outcome: &ActionOutcome) -> serde_json::Value {
        serde_json::to_value(outcome).unwrap()
    }

    #[test]
    fn run_hands_the_command_to_kenneld_with_the_payload_on_stdin() {
        assert_eq!(
            json(&outcome_for("run", "jq -r .title >> ~/m.txt")),
            serde_json::json!({"kind": "RunCommand", "detail": {"command": "jq -r .title >> ~/m.txt", "stdin": null}})
        );
    }

    #[test]
    fn an_empty_command_fails() {
        assert_eq!(json(&outcome_for("run", "  ")), serde_json::json!({"kind": "Failed", "detail": "the command param is empty"}));
    }

    #[test]
    fn an_unknown_action_fails() {
        assert_eq!(json(&outcome_for("nope", "ls"))["kind"], "Failed");
    }
}
