//! The interface a desktop front end drives: events, approvals, cancel, undo.

use std::sync::{Arc, mpsc};
use std::time::Duration;

use serde_json::json;
use whim::agent::{Agent, AgentConfig};
use whim::command_rules::CommandRules;
use whim::host::{Event, Host, Past, Reply, history, replay, sessions};
use whim::image::Image;
use whim::message::ToolCall;
use whim::permissions::{Mode, PermissionPolicy};
use whim::provider::{ModelResponse, ScriptedProvider, text_response, tool_response};
use whim::redact::Redactor;

fn call(name: &str, args: serde_json::Value) -> ModelResponse {
    tool_response(vec![ToolCall {
        id: format!("call-{name}"),
        name: name.into(),
        raw_arguments: args.to_string(),
        arguments: args,
        parse_error: None,
    }])
}

fn agent(dir: &std::path::Path, script: Vec<ModelResponse>, write: Mode) -> Agent {
    Agent::new(
        dir,
        Box::new(ScriptedProvider::new(script)),
        AgentConfig {
            persist: true,
            verify_nudge: false,
            ..Default::default()
        },
        PermissionPolicy::new(Mode::Ask, write),
        Redactor::from_env(std::iter::empty()),
    )
    .unwrap()
}

fn start(agent: Agent) -> (Host, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel();
    let host = Host::start(
        agent,
        Arc::new(move |e| {
            let _ = tx.send(e);
        }),
    );
    (host, rx)
}

/// Events up to and including the first that `stop` accepts.
fn until(rx: &mpsc::Receiver<Event>, stop: impl Fn(&Event) -> bool) -> Vec<Event> {
    let mut seen = Vec::new();
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(30))
            .unwrap_or_else(|_| panic!("no matching event after {seen:?}"));
        let done = stop(&e);
        seen.push(e);
        if done {
            return seen;
        }
    }
}

fn approval(rx: &mpsc::Receiver<Event>) -> (u64, String, Vec<String>) {
    match until(rx, |e| matches!(e, Event::Approval { .. })).pop() {
        Some(Event::Approval {
            id,
            detail,
            prefixes,
            ..
        }) => (id, detail, prefixes),
        _ => unreachable!(),
    }
}

fn done(rx: &mpsc::Receiver<Event>) -> Vec<Event> {
    until(rx, |e| matches!(e, Event::Done { .. }))
}

#[test]
fn approval_blocks_the_command_until_it_is_answered() {
    let dir = tempfile::tempdir().unwrap();
    let (host, rx) = start(agent(
        dir.path(),
        vec![
            call("exec", json!({"cmd": "echo from-the-model"})),
            text_response("Done."),
        ],
        Mode::Allow,
    ));
    host.run("say something").unwrap();
    let (id, detail, _) = approval(&rx);
    assert_eq!(detail, "echo from-the-model");
    assert!(host.run("another").is_err(), "one task at a time");
    assert!(host.answer(id + 1, Reply::Once).is_err(), "stale id");
    host.answer(id, Reply::Once).unwrap();
    let events = done(&rx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ToolEnd { ok: true, .. }))
    );
    assert!(host.answer(id, Reply::Once).is_err(), "already answered");
    assert!(!host.is_busy());
}

#[test]
fn a_refusal_reaches_the_model_and_runs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let (host, rx) = start(agent(
        dir.path(),
        vec![
            call("exec", json!({"cmd": "echo x > ran"})),
            text_response("Understood."),
        ],
        Mode::Allow,
    ));
    host.run("touch a file").unwrap();
    let (id, ..) = approval(&rx);
    host.answer(id, Reply::Deny(Some("use write instead".into())))
        .unwrap();
    let events = done(&rx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::ToolEnd { ok: false, .. }))
    );
    assert!(!marker.exists());
}

#[test]
fn cancel_refuses_the_pending_command_and_ends_the_task() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("ran");
    let (host, rx) = start(agent(
        dir.path(),
        vec![
            call("exec", json!({"cmd": "echo x > ran"})),
            text_response("unreached"),
        ],
        Mode::Allow,
    ));
    host.run("touch a file").unwrap();
    let (id, ..) = approval(&rx);
    host.cancel();
    match done(&rx).pop() {
        Some(Event::Done { status, .. }) => assert_eq!(status, "interrupted"),
        other => panic!("{other:?}"),
    }
    assert!(!marker.exists());
    assert!(host.answer(id, Reply::Once).is_err());
}

#[test]
fn a_write_shows_its_diff_first_and_can_be_undone() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "old\n").unwrap();
    let (host, rx) = start(agent(
        dir.path(),
        vec![
            call("write", json!({"path": "a.txt", "content": "new\n"})),
            text_response("Changed."),
        ],
        Mode::Ask,
    ));
    host.run("change the file").unwrap();
    let id = match until(&rx, |e| matches!(e, Event::Approval { .. })).pop() {
        Some(Event::Approval { id, diff, .. }) => {
            let diff = diff.expect("a preview");
            assert_eq!((diff.added, diff.removed), (1, 1));
            id
        }
        _ => unreachable!(),
    };
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old\n");
    host.answer(id, Reply::Once).unwrap();
    assert!(
        done(&rx)
            .iter()
            .any(|e| matches!(e, Event::FileChanged { created: false, .. }))
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new\n");
    host.undo().unwrap();
    until(&rx, |e| matches!(e, Event::Undone { .. }));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "old\n");
}

#[test]
fn a_saved_session_is_listed_and_read_back() {
    let dir = tempfile::tempdir().unwrap();
    let (host, rx) = start(agent(
        dir.path(),
        vec![text_response("Hello.")],
        Mode::Allow,
    ));
    host.run("Greet me\nplease").unwrap();
    done(&rx);
    let id = host.session_id().to_string();
    drop(host);
    let listed = sessions(dir.path());
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id.as_str(), listed[0].title.as_str()),
        (id.as_str(), "Greet me")
    );
    let resumed = Agent::resume(
        dir.path(),
        Box::new(ScriptedProvider::new(vec![])),
        AgentConfig::default(),
        PermissionPolicy::default(),
        Redactor::from_env(std::iter::empty()),
        &id,
    )
    .unwrap();
    assert_eq!(
        history(&resumed),
        [
            Past::Said {
                text: "Greet me\nplease".into(),
                images: vec![]
            },
            Past::Text {
                text: "Hello.".into()
            }
        ]
    );
}

#[test]
fn a_reopened_session_replays_its_diffs_and_checks() {
    let dir = tempfile::tempdir().unwrap();
    let (host, rx) = start(agent(
        dir.path(),
        vec![
            call("write", json!({"path": "a.txt", "content": "new\n"})),
            text_response("Changed."),
        ],
        Mode::Allow,
    ));
    host.set_check(Some("echo fine")).unwrap();
    host.run("make a file").unwrap();
    let live = done(&rx);
    let id = host.session_id().to_string();
    drop(host);

    let shown = replay(dir.path(), &id).expect("a record");
    let kinds: Vec<&str> = shown.iter().filter_map(|e| e["type"].as_str()).collect();
    assert_eq!(kinds.first(), Some(&"started"));
    assert_eq!(kinds.last(), Some(&"done"));
    let change = shown.iter().find(|e| e["type"] == "file_changed").unwrap();
    assert_eq!(change["diff"]["added"], 1);
    assert_eq!(shown.last().unwrap()["verification"]["status"], "verified");
    assert!(
        live.iter()
            .any(|e| matches!(e, Event::Notice { text } if text.starts_with("check passed")))
    );
    assert!(replay(dir.path(), "../../x").is_none());

    // Used since without the record, as from the terminal: it no longer matches.
    let mut other = Agent::resume(
        dir.path(),
        Box::new(ScriptedProvider::new(vec![text_response("Hi.")])),
        AgentConfig::default(),
        PermissionPolicy::default(),
        Redactor::from_env(std::iter::empty()),
        &id,
    )
    .unwrap();
    other.run("hello");
    assert!(replay(dir.path(), &id).is_none());
}

#[test]
fn a_check_that_a_deny_rule_matches_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut a = agent(dir.path(), vec![], Mode::Allow);
    a.permissions = PermissionPolicy::new(Mode::Ask, Mode::Allow)
        .with_rules(CommandRules::new(&[], &["rm".to_string()]).unwrap());
    let (host, _rx) = start(a);
    assert!(host.set_check(Some("rm -rf x")).is_err());
    assert!(host.set_check(Some("echo ok")).is_ok());
    assert!(host.set_effort(Some("enormous")).is_err());
}

#[test]
fn images_go_with_the_task_and_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let (host, rx) = start(agent(
        dir.path(),
        vec![text_response("A picture.")],
        Mode::Allow,
    ));
    let image = Image::from_bytes("shot.png", b"\x89PNG\r\n\x1a\nrest").unwrap();
    assert!(Image::from_bytes("notes.png", b"text").is_err());
    host.run_with("what is this?", vec![image]).unwrap();
    let events = done(&rx);
    assert_eq!(
        events.first(),
        Some(&Event::Started {
            task: "what is this?".into(),
            images: vec!["shot.png".into()]
        })
    );
}

#[test]
fn compacting_replaces_the_conversation_with_a_summary() {
    let dir = tempfile::tempdir().unwrap();
    let (host, rx) = start(agent(
        dir.path(),
        vec![text_response("Hello."), text_response("We said hello.")],
        Mode::Allow,
    ));
    host.run("greet me").unwrap();
    done(&rx);
    host.compact(None).unwrap();
    let events = until(&rx, |e| {
        matches!(e, Event::Compacted { .. } | Event::Error { .. })
    });
    assert_eq!(events.first(), Some(&Event::Compacting));
    assert!(matches!(
        events.last(),
        Some(Event::Compacted { note: None, .. })
    ));
    assert!(!host.is_busy());
}
