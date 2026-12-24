//! End-to-end agent tests with scripted providers (no model inference).
#![cfg_attr(not(unix), allow(unused_imports))]

use std::fs;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use serde_json::json;
use whim::agent::{Agent, AgentConfig, Status, UiEvent};
use whim::events::{load_events, summarize};
use whim::message::{Role, ToolCall};
use whim::permissions::{Approval, Capability, Mode, PermissionPolicy};
use whim::provider::{
    ModelResponse, ProviderError, ScriptedProvider, Usage, text_response, tool_response,
};
use whim::redact::Redactor;
use whim::verify::VerificationStatus;

fn call(id: &str, name: &str, args: serde_json::Value) -> ToolCall {
    ToolCall::new(id, name, args)
}

fn agent(
    ws: &std::path::Path,
    p: &ScriptedProvider,
    cfg: AgentConfig,
    perms: PermissionPolicy,
) -> Agent {
    Agent::new(ws, Box::new(p.clone()), cfg, perms, Redactor::default()).unwrap()
}

#[cfg(unix)]
#[test]
fn vertical_slice_bugfix_with_edit_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let ws = dir.path();
    fs::write(
        ws.join("mathlib.sh"),
        "multiply() { echo $(( $1 + $2 )); }\n",
    )
    .unwrap();
    fs::write(
        ws.join("test.sh"),
        ". ./mathlib.sh\n[ \"$(multiply 3 4)\" = 12 ] && echo OK || exit 1\n",
    )
    .unwrap();
    let with_usage = |mut r: ModelResponse, u: Usage| {
        r.usage = u;
        r
    };
    let p = ScriptedProvider::new(vec![
        with_usage(
            tool_response(vec![call("c1", "find", json!({"glob": "*.sh"}))]),
            Usage {
                prompt_tokens: 120,
                completion_tokens: 12,
                cache_n: 0,
                prompt_n: 120,
            },
        ),
        with_usage(
            tool_response(vec![call(
                "c2",
                "edit",
                json!({"path": "mathlib.sh", "old": "$1 - $2", "new": "$1 * $2"}),
            )]),
            Usage {
                prompt_tokens: 160,
                completion_tokens: 20,
                cache_n: 100,
                prompt_n: 60,
            },
        ),
        // Identical failed edit: blocked by the loop guard without executing.
        with_usage(
            tool_response(vec![call(
                "c3",
                "edit",
                json!({"path": "mathlib.sh", "old": "$1 - $2", "new": "$1 * $2"}),
            )]),
            Usage {
                prompt_tokens: 220,
                completion_tokens: 20,
                cache_n: 150,
                prompt_n: 70,
            },
        ),
        with_usage(
            tool_response(vec![call(
                "c4",
                "edit",
                json!({"path": "mathlib.sh", "old": "$1 + $2", "new": "$1 * $2"}),
            )]),
            Usage {
                prompt_tokens: 260,
                completion_tokens: 20,
                cache_n: 210,
                prompt_n: 50,
            },
        ),
        with_usage(
            tool_response(vec![call("c5", "exec", json!({"cmd": "sh test.sh"}))]),
            Usage {
                prompt_tokens: 300,
                completion_tokens: 15,
                cache_n: 250,
                prompt_n: 50,
            },
        ),
        with_usage(
            text_response("Fixed multiply and verified test.sh prints OK."),
            Usage {
                prompt_tokens: 320,
                completion_tokens: 18,
                cache_n: 290,
                prompt_n: 30,
            },
        ),
    ]);
    let mut a = agent(
        ws,
        &p,
        AgentConfig {
            max_turns: 10,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
    );
    let r = a.run("Fix multiply in mathlib.sh and verify it passes.");
    assert_eq!(r.status, Status::Completed, "{r:?}");
    assert_eq!(
        (r.turns, r.tool_calls, r.guard_interventions, r.cache_n),
        (6, 5, 1, 1000)
    );
    assert!(
        fs::read_to_string(ws.join("mathlib.sh"))
            .unwrap()
            .contains("$1 * $2")
    );
    let reqs = p.requests.lock().unwrap();
    let exec_result = reqs[5]
        .0
        .iter()
        .rev()
        .find(|m| m.role == Role::Tool)
        .unwrap();
    assert!(
        exec_result.content.as_deref().unwrap().contains("OK"),
        "{exec_result:?}"
    );
    drop(reqs);

    let events = load_events(r.events_path.as_ref().unwrap()).unwrap();
    let s = summarize(&events);
    assert_eq!(s.final_status, "completed");
    assert_eq!(s.guard_interventions, 1);
    assert!(s.in_flight_tools.is_empty());
    assert_eq!(r.verification.status, VerificationStatus::Verified, "{r:?}");
    assert_eq!(r.verification.test_command.as_deref(), Some("sh test.sh"));
    assert_eq!(s.verification.as_deref(), Some("verified"));
}

#[test]
fn success_claim_without_tests_is_reported_unverified() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "old\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call(
            "e1",
            "edit",
            json!({"path": "a.txt", "old": "old", "new": "new"}),
        )]),
        text_response("Done. All tests pass."),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            verify_nudge: false,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
    );
    let r = a.run("change old to new");
    // The model's claim is kept as its answer; Whim's own observation differs.
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.final_answer, "Done. All tests pass.");
    assert_eq!(r.verification.status, VerificationStatus::Unverified);
    assert_eq!((r.verification.changes, r.verification.test_runs), (1, 0));

    // A read-only follow-up task starts fresh: nothing changed, nothing to verify.
    let p2 = ScriptedProvider::new(vec![text_response("It says new.")]);
    let mut a = agent(
        dir.path(),
        &p2,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("what does a.txt say?");
    assert_eq!(r.verification.status, VerificationStatus::NoChanges);
}

#[cfg(unix)]
fn edit_a(id: &str, old: &str, new: &str) -> ModelResponse {
    tool_response(vec![call(
        id,
        "edit",
        json!({"path": "a.txt", "old": old, "new": new}),
    )])
}

#[cfg(unix)]
#[test]
fn untested_changes_get_one_request_for_a_test_run() {
    let run_check = |id| tool_response(vec![call(id, "exec", json!({"cmd": "sh check.sh"}))]);
    let start = |replies: Vec<ModelResponse>, nudge: bool, perms: PermissionPolicy| {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "old\n").unwrap();
        fs::write(dir.path().join("check.sh"), "grep -q good a.txt\n").unwrap();
        let p = ScriptedProvider::new(replies);
        let cfg = AgentConfig {
            test_commands: vec!["sh check.sh".into()],
            verify_nudge: nudge,
            ..Default::default()
        };
        let r = agent(dir.path(), &p, cfg, perms).run("fix it");
        let asked = p.requests.lock().unwrap().iter().any(|(msgs, _)| {
            msgs.iter().any(|m| {
                m.role == Role::User && m.content.as_deref().unwrap_or("").contains("no test ran")
            })
        });
        (r, asked)
    };

    // The check fails, the model fixes the file, and the new answer counts.
    let (r, asked) = start(
        vec![
            edit_a("e1", "old", "bad"),
            text_response("done"),
            run_check("t1"),
            edit_a("e2", "bad", "good"),
            run_check("t2"),
            text_response("done, and tested"),
        ],
        true,
        PermissionPolicy::allow_all(),
    );
    assert!(asked);
    assert_eq!(r.final_answer, "done, and tested");
    assert_eq!(r.verification.status, VerificationStatus::Verified);

    // Asked only once, even if the model declines.
    let (r, asked) = start(
        vec![
            edit_a("e1", "old", "new"),
            text_response("done"),
            text_response("nothing to run"),
        ],
        true,
        PermissionPolicy::allow_all(),
    );
    assert!(asked);
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.final_answer, "nothing to run");

    // A provider failure on the extra request does not undo a finished task.
    let (r, asked) = start(
        vec![edit_a("e1", "old", "new"), text_response("done")],
        true,
        PermissionPolicy::allow_all(),
    );
    assert!(asked);
    assert_eq!(
        (r.status, r.final_answer.as_str()),
        (Status::Completed, "done")
    );

    // Not asked when switched off, or when commands are not permitted.
    for (nudge, perms) in [
        (false, PermissionPolicy::allow_all()),
        (true, PermissionPolicy::default()),
    ] {
        let (r, asked) = start(
            vec![edit_a("e1", "old", "new"), text_response("done")],
            nudge,
            perms,
        );
        assert!(!asked);
        assert_eq!(r.final_answer, "done");
    }
}

#[cfg(unix)]
#[test]
fn failing_test_after_last_edit_is_reported_failed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "old\n").unwrap();
    fs::write(dir.path().join("test.sh"), "grep -q fixed a.txt\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call(
            "e1",
            "edit",
            json!({"path": "a.txt", "old": "old", "new": "new"}),
        )]),
        tool_response(vec![call("t1", "exec", json!({"cmd": "sh test.sh"}))]),
        text_response("Fixed."),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("fix it");
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.verification.status, VerificationStatus::Failed, "{r:?}");
    assert_eq!(r.verification.exit_code, Some(1));
}

#[test]
fn search_streak_stops_cleanly_and_every_call_gets_a_result() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("readme.txt"), "hello world\n").unwrap();
    // Find-only turns: successful reads would reset the streak.
    let p = ScriptedProvider::new(
        (0..8)
            .map(|i| {
                tool_response(vec![call(
                    &format!("s{i}"),
                    "find",
                    json!({"pattern": format!("missing_{i}")}),
                )])
            })
            .collect(),
    );
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            max_turns: 10,
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let r = a.run("Find a nonexistent token.");
    assert_eq!(r.status, Status::LoopDetected);
    assert!(r.stop_reason.contains("search_streak"));
    assert!(r.tool_calls <= 5);
    assert_tool_calls_answered(a.messages());
}

fn assert_tool_calls_answered(msgs: &[whim::message::Message]) {
    for (i, m) in msgs.iter().enumerate() {
        for tc in &m.tool_calls {
            let answered = msgs[i + 1..]
                .iter()
                .take_while(|n| n.role == Role::Tool)
                .any(|n| n.tool_call_id.as_deref() == Some(&tc.id));
            assert!(answered, "tool call {} has no result", tc.id);
        }
    }
}

#[test]
fn progressive_discovery_through_provider_requests() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call(
            "c1",
            "load_tools",
            json!({"names": ["read_obs"]}),
        )]),
        text_response("ok"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    assert_eq!(a.run("x").status, Status::Completed);
    let first = p.tool_names(0);
    assert!(
        first.contains(&"load_tools".to_string()),
        "load_tools must be in the first request: {first:?}"
    );
    assert!(!first.contains(&"read_obs".to_string()));
    let reqs = p.requests.lock().unwrap();
    let desc = reqs[0]
        .1
        .iter()
        .find(|s| s["function"]["name"] == "load_tools")
        .unwrap()["function"]["description"]
        .as_str()
        .unwrap()
        .to_string();
    drop(reqs);
    assert!(desc.contains("read_obs"), "{desc}");
    assert!(p.tool_names(1).contains(&"read_obs".to_string()));
}

#[test]
fn spilled_output_is_read_back_without_changing_the_tools() {
    let dir = tempfile::tempdir().unwrap();
    let big: String = (1..=400)
        .map(|i| format!("row {i:04} {}\n", "z".repeat(20)))
        .collect();
    fs::write(dir.path().join("big.txt"), &big).unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "find", json!({"pattern": "row"}))]),
        tool_response(vec![call(
            "c2",
            "read",
            json!({"path": "obs_0001", "start": 50, "end": 60}),
        )]),
        text_response("done"),
    ]);
    let cfg = AgentConfig {
        inline_obs_limit: 2000,
        ..Default::default()
    };
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::default());
    assert_eq!(a.run("read it").status, Status::Completed);
    // A changed tool list would cost the server its cached prompt prefix.
    assert_eq!(p.tool_names(1), p.tool_names(0));
    let reqs = p.requests.lock().unwrap();
    let spilled = reqs[1].0.last().unwrap().content.clone().unwrap();
    assert!(
        spilled.contains("obs_0001") && spilled.len() < 2500,
        "{}",
        spilled.len()
    );
    let reread = reqs[2].0.last().unwrap().content.clone().unwrap();
    assert!(reread.contains("row 0055"), "{reread}");
}

/// Three files of about 5 KB each: over the generic inline limit, under one page.
fn write_modules(dir: &std::path::Path) {
    for name in ["a.py", "b.py", "c.py"] {
        let body: String = (1..=120)
            .map(|i| format!("{name} line {i:04} {}\n", "x".repeat(24)))
            .collect();
        fs::write(dir.join(name), body).unwrap();
    }
}

#[test]
fn a_page_of_source_reaches_the_model_whole() {
    let dir = tempfile::tempdir().unwrap();
    write_modules(dir.path());
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "read", json!({"path": "a.py"}))]),
        text_response("done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::default(),
    );
    assert_eq!(a.run("read it").status, Status::Completed);
    let reqs = p.requests.lock().unwrap();
    let seen = reqs[1].0.last().unwrap().content.clone().unwrap();
    assert!(seen.len() > AgentConfig::default().inline_obs_limit);
    for i in 1..=120 {
        assert!(seen.contains(&format!("a.py line {i:04}")), "line {i}");
    }
    assert!(!seen.contains("obs_0001"), "{seen}");
}

#[test]
fn long_reads_page_at_a_line_boundary_that_fits_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    let body: String = (1..=200)
        .map(|i| format!("row {i:04} {}\n", "z".repeat(90)))
        .collect();
    fs::write(dir.path().join("wide.txt"), body).unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call(
            "c1",
            "read",
            json!({"path": "wide.txt", "start": 1, "end": 200}),
        )]),
        text_response("done"),
    ]);
    let cfg = AgentConfig::default();
    let page = cfg.budget.max_tokens / 2;
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::default());
    a.run("read it");
    let reqs = p.requests.lock().unwrap();
    let seen = reqs[1].0.last().unwrap().content.clone().unwrap();
    assert!(seen.len() <= page + 100, "{}", seen.len());
    let last = seen.lines().filter(|l| l.contains(": row ")).count();
    assert!(seen.contains(&format!("row {last:04}")), "{seen}");
    assert!(
        seen.ends_with(&format!("pass start={})", last + 1)),
        "{seen}"
    );
}

#[test]
fn many_reads_in_one_turn_cannot_fill_the_context() {
    let dir = tempfile::tempdir().unwrap();
    write_modules(dir.path());
    let reads = ["a.py", "b.py", "c.py"]
        .iter()
        .map(|f| call(f, "read", json!({"path": f})))
        .collect();
    let p = ScriptedProvider::new(vec![
        tool_response(reads),
        tool_response(vec![call("again", "read", json!({"path": "c.py"}))]),
        text_response("done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::default(),
    );
    a.run("read them");
    let reqs = p.requests.lock().unwrap();
    let texts = tool_texts(&reqs[2].0);
    let spilled: Vec<bool> = texts.iter().map(|(_, t)| t.contains("obs_0")).collect();
    // The third read of the turn exceeds the allowance; the next turn starts fresh.
    assert_eq!(spilled, [false, false, true, false]);
}

#[test]
fn invalid_tool_arguments_are_reported_not_executed() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![ToolCall::from_raw(
            "c1",
            "write",
            "{\"path\": \"x.txt\", \"content\": ",
        )]),
        tool_response(vec![call("c2", "nope", json!({}))]),
        text_response("gave up"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let r = a.run("x");
    assert_eq!(r.status, Status::Completed);
    assert!(!dir.path().join("x.txt").exists());
    let reqs = p.requests.lock().unwrap();
    assert!(
        reqs[1]
            .0
            .last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .contains("not valid JSON")
    );
    assert!(
        reqs[2]
            .0
            .last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .contains("unknown tool")
    );
}

#[test]
fn provider_errors_and_truncation_are_distinct_statuses() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::with_results(vec![Err(ProviderError::Malformed(
        "missing choices[0]".into(),
    ))]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let r = a.run("x");
    assert_eq!(r.status, Status::ProviderError);
    assert!(r.final_answer.contains("missing choices"));

    let mut cut = text_response("The answer is");
    cut.finish_reason = "length".into();
    // The model is asked to continue a cut-off reply up to three times.
    let p = ScriptedProvider::new(vec![cut; 4]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    assert_eq!(a.run("x").status, Status::Truncated);
}

#[test]
fn exec_approval_flow_and_denial_feedback() {
    let dir = tempfile::tempdir().unwrap();
    let asked = Arc::new(Mutex::new(Vec::<String>::new()));
    let asked2 = asked.clone();
    let perms = PermissionPolicy::new(Mode::Ask, Mode::Allow).with_approver(Box::new(
        move |cap, _tool, args| {
            assert_eq!(cap, Capability::Exec);
            asked2
                .lock()
                .unwrap()
                .push(args["cmd"].as_str().unwrap().to_string());
            Approval::Deny
        },
    ));
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "exec", json!({"cmd": "touch pwned"}))]),
        text_response("ok"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        perms,
    );
    a.run("x");
    assert_eq!(*asked.lock().unwrap(), vec!["touch pwned"]);
    assert!(!dir.path().join("pwned").exists());
    let reqs = p.requests.lock().unwrap();
    assert!(
        reqs[1]
            .0
            .last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .contains("permission denied")
    );
}

#[cfg(unix)]
#[test]
fn interruption_kills_running_tool_and_keeps_transcript_valid() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![
            call("c1", "exec", json!({"cmd": "sleep 30"})),
            call("c2", "read", json!({"path": "."})),
        ]),
        text_response("never"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let cancel = a.cancel_handle();
    a.set_observer(Box::new(move |ev| {
        if let UiEvent::ToolStart { name: "exec", .. } = ev {
            let c = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(150));
                c.store(true, Ordering::SeqCst);
            });
        }
    }));
    let t = std::time::Instant::now();
    let r = a.run("x");
    assert_eq!(r.status, Status::Interrupted);
    assert!(t.elapsed().as_secs() < 5);
    assert_tool_calls_answered(a.messages());
    assert_eq!(
        p.requests.lock().unwrap().len(),
        1,
        "no further model request after interrupt"
    );
    // The conversation can continue after an interruption.
    assert_eq!(a.run("go on").status, Status::Completed);
}

#[test]
fn resume_reconciles_unfinished_tool_calls() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "read", json!({"path": "."}))]),
        text_response("first done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::default(),
    );
    a.run("first task");
    let sid = a.session_id().to_string();
    drop(a);

    // Simulate a crash mid-tool: append a dangling tool call to the transcript.
    let tpath = dir
        .path()
        .join(".whim/sessions")
        .join(&sid)
        .join("transcript.json");
    let mut t: serde_json::Value = serde_json::from_slice(&fs::read(&tpath).unwrap()).unwrap();
    t["messages"].as_array_mut().unwrap().push(json!({"role": "assistant", "content": null, "tool_calls": [{"id": "dangling", "type": "function", "function": {"name": "exec", "arguments": "{\"cmd\":\"make deploy\"}"}}]}));
    fs::write(&tpath, serde_json::to_vec(&t).unwrap()).unwrap();

    let p2 = ScriptedProvider::new(vec![text_response("resumed")]);
    let mut b = Agent::resume(
        dir.path(),
        Box::new(p2.clone()),
        AgentConfig::default(),
        PermissionPolicy::default(),
        Redactor::default(),
        &sid,
    )
    .unwrap();
    let r = b.run("continue");
    assert_eq!(r.status, Status::Completed);
    let reqs = p2.requests.lock().unwrap();
    let msgs = &reqs[0].0;
    let unknown = msgs
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("dangling"))
        .unwrap();
    assert!(
        unknown
            .content
            .as_deref()
            .unwrap()
            .contains("result unknown")
    );
    assert!(
        msgs.iter()
            .any(|m| m.content.as_deref() == Some("first task"))
    );
    assert_tool_calls_answered(msgs);

    assert!(
        Agent::resume(
            dir.path(),
            Box::new(ScriptedProvider::default()),
            AgentConfig::default(),
            PermissionPolicy::default(),
            Redactor::default(),
            "../../etc"
        )
        .is_err()
    );
}

#[cfg(unix)]
#[test]
fn secrets_are_redacted_from_model_context_and_persisted_files() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "sk-live-0123456789abcdef";
    fs::write(dir.path().join(".env"), format!("API_KEY={secret}\n")).unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "read", json!({"path": ".env"}))]),
        text_response("done"),
    ]);
    let mut a = Agent::new(
        dir.path(),
        Box::new(p.clone()),
        AgentConfig::default(),
        PermissionPolicy::default(),
        Redactor::new(vec![secret.to_string()]),
    )
    .unwrap();
    a.run(&format!("my key is {secret}"));
    let reqs = p.requests.lock().unwrap();
    assert!(
        !reqs[1]
            .0
            .last()
            .unwrap()
            .content
            .as_deref()
            .unwrap()
            .contains(secret)
    );
    let sdir = dir.path().join(".whim/sessions").join(a.session_id());
    for f in ["events.jsonl", "transcript.json"] {
        let body = fs::read_to_string(sdir.join(f)).unwrap();
        assert!(!body.contains(secret), "{f} leaks the secret");
    }
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        fs::metadata(sdir.join("events.jsonl"))
            .unwrap()
            .permissions()
            .mode()
            & 0o077,
        0
    );
    assert_eq!(
        fs::read_to_string(dir.path().join(".whim/.gitignore")).unwrap(),
        "*\n"
    );
}

#[test]
fn conversation_continues_across_runs() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![text_response("one"), text_response("two")]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    assert_eq!(a.run("first").final_answer, "one");
    assert_eq!(a.run("second").final_answer, "two");
    let reqs = p.requests.lock().unwrap();
    let roles: Vec<Role> = reqs[1].0.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [Role::System, Role::User, Role::Assistant, Role::User]
    );
}

fn thinking_call(id: &str, path: &str, thought: &str) -> ModelResponse {
    ModelResponse {
        reasoning: thought.into(),
        ..tool_response(vec![call(id, "read", json!({"path": path}))])
    }
}

fn reasoning_seen(p: &ScriptedProvider, request: usize) -> Vec<String> {
    p.requests.lock().unwrap()[request]
        .0
        .iter()
        .filter_map(|m| m.reasoning.as_ref().map(|r| r.text().to_string()))
        .collect()
}

#[test]
fn reasoning_returns_with_tool_results_until_the_task_ends() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        thinking_call("c1", ".", "first the token sk-secret-123456"),
        thinking_call("c2", ".", "then this"),
        text_response("done"),
        text_response("next"),
    ]);
    let mut a = Agent::new(
        dir.path(),
        Box::new(p.clone()),
        AgentConfig::default(),
        PermissionPolicy::default(),
        Redactor::new(vec!["sk-secret-123456".into()]),
    )
    .unwrap();
    a.run("go");
    let seen = reasoning_seen(&p, 2);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[0].starts_with("first the token") && !seen[0].contains("sk-secret"));
    assert_eq!(seen[1], "then this");
    // A new task starts without the old scratch work.
    a.run("something else");
    assert!(reasoning_seen(&p, 3).is_empty());
}

#[test]
fn a_provider_that_refuses_reasoning_gets_the_request_again_without_it() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::with_results(vec![
        Ok(thinking_call("c1", ".", "one")),
        Err(ProviderError::Http {
            status: 400,
            detail: "unknown field: reasoning_content".into(),
        }),
        Ok(thinking_call("c2", ".", "two")),
        Ok(text_response("done")),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::default(),
    );
    assert_eq!(a.run("go").status, Status::Completed);
    assert_eq!(reasoning_seen(&p, 1), ["one"]);
    assert!(reasoning_seen(&p, 2).is_empty());
    assert!(reasoning_seen(&p, 3).is_empty());
}

fn reasoning_only(text: &str, finish: &str) -> ModelResponse {
    ModelResponse {
        reasoning: text.into(),
        finish_reason: finish.into(),
        ..Default::default()
    }
}

/// Regression: with Qwen3.5 9B in thinking mode, the final turn's answer arrived only
/// as reasoning, and `whim run` finished "completed" with an empty answer and printed
/// nothing.
#[test]
fn final_answer_falls_back_to_reasoning_when_content_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "read", json!({"path": "."}))]),
        reasoning_only("  All tests pass now.\n", "stop"),
        text_response("next"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            reasoning_answer: true,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
    );
    let shown = Arc::new(Mutex::new(String::new()));
    let notices = Arc::new(Mutex::new(Vec::<String>::new()));
    let (s2, n2) = (shown.clone(), notices.clone());
    a.set_observer(Box::new(move |ev| match ev {
        UiEvent::Text(t) => s2.lock().unwrap().push_str(t),
        UiEvent::Notice(n) => n2.lock().unwrap().push(n.to_string()),
        _ => {}
    }));
    let r = a.run("fix it");
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.final_answer, "All tests pass now.");
    assert!(
        r.answer_from_reasoning,
        "the result says where the answer came from"
    );
    assert_eq!(*shown.lock().unwrap(), "All tests pass now.");
    assert!(
        notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("reasoning")),
        "the user is told the answer came from reasoning"
    );
    let events = load_events(r.events_path.as_ref().unwrap()).unwrap();
    assert!(events.iter().any(|e| e["type"] == "answer_from_reasoning"));
    // The answer is kept in the history so a follow-up turn has it.
    let r2 = a.run("and then?");
    assert_eq!(r2.final_answer, "next");
    let reqs = p.requests.lock().unwrap();
    let last = &reqs.last().unwrap().0;
    let prev = &last[last.len() - 2];
    assert_eq!(prev.role, Role::Assistant);
    assert_eq!(prev.content.as_deref(), Some("All tests pass now."));
}

#[test]
fn reasoning_cut_off_by_max_tokens_is_not_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(
        (0..4)
            .map(|_| reasoning_only("Let me think about", "length"))
            .collect(),
    );
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            reasoning_answer: true,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
    );
    let r = a.run("x");
    assert_eq!(r.status, Status::Truncated);
    assert_eq!(r.final_answer, "");
    assert!(
        r.stop_reason.contains("still reasoning"),
        "{}",
        r.stop_reason
    );
}

#[test]
fn content_wins_over_reasoning() {
    let dir = tempfile::tempdir().unwrap();
    let mut resp = text_response("Done.");
    resp.reasoning = "private chain of thought".into();
    let p = ScriptedProvider::new(vec![resp]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("x");
    assert_eq!(r.final_answer, "Done.");
    assert!(
        !a.messages().iter().any(|m| m
            .content
            .as_deref()
            .is_some_and(|c| c.contains("chain of thought"))),
        "reasoning is not added to the history"
    );
}

/// Review follow-up: reasoning channels are not guaranteed to be user-facing, so the
/// fallback is opt-in at the library level (the CLI enables it for local servers).
#[test]
fn reasoning_only_answer_is_not_used_when_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![reasoning_only("internal deliberation", "stop")]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let shown = Arc::new(Mutex::new(String::new()));
    let notices = Arc::new(Mutex::new(Vec::<String>::new()));
    let (s2, n2) = (shown.clone(), notices.clone());
    a.set_observer(Box::new(move |ev| match ev {
        UiEvent::Text(t) => s2.lock().unwrap().push_str(t),
        UiEvent::Notice(n) => n2.lock().unwrap().push(n.to_string()),
        _ => {}
    }));
    let r = a.run("x");
    assert_eq!(r.final_answer, "");
    assert!(!r.answer_from_reasoning);
    assert_eq!(*shown.lock().unwrap(), "", "reasoning is never displayed");
    assert!(
        notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("--reasoning-answer"))
    );
    assert!(
        !a.messages().iter().any(|m| m
            .content
            .as_deref()
            .is_some_and(|c| c.contains("deliberation"))),
        "reasoning is not added to the history"
    );
    let events = load_events(r.events_path.as_ref().unwrap()).unwrap();
    assert!(events.iter().any(|e| e["type"] == "reasoning_only_answer"));
    assert!(!events.iter().any(|e| e["type"] == "answer_from_reasoning"));
}

fn tool_texts(msgs: &[whim::message::Message]) -> Vec<(String, String)> {
    msgs.iter()
        .filter(|m| m.role == Role::Tool)
        .map(|m| {
            (
                m.tool_call_id.clone().unwrap_or_default(),
                m.content.clone().unwrap_or_default(),
            )
        })
        .collect()
}

fn run_events(r: &whim::agent::AgentResult) -> Vec<serde_json::Value> {
    load_events(r.events_path.as_ref().unwrap()).unwrap()
}

#[test]
fn independent_reads_run_as_one_batch_with_results_in_call_order() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
    fs::write(dir.path().join("b.txt"), "beta\n").unwrap();
    fs::write(dir.path().join("c.rs"), "fn gamma() {}\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![
            call("r1", "read", json!({"path": "a.txt"})),
            call("r2", "find", json!({"pattern": "gamma"})),
            call("r3", "read", json!({"path": "b.txt"})),
            call("r4", "read", json!({"path": "missing.txt"})),
        ]),
        text_response("done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::default(),
    );
    let r = a.run("look around");
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.tool_calls, 4);
    let texts = tool_texts(a.messages());
    let ids: Vec<&str> = texts.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["r1", "r2", "r3", "r4"]);
    assert!(texts[0].1.contains("alpha"), "{}", texts[0].1);
    assert!(texts[1].1.contains("c.rs"), "{}", texts[1].1);
    assert!(texts[2].1.contains("beta"), "{}", texts[2].1);
    assert!(texts[3].1.contains("error"), "{}", texts[3].1);

    let events = run_events(&r);
    let starts: Vec<&serde_json::Value> = events
        .iter()
        .filter(|e| e["type"] == "tool_start")
        .collect();
    assert_eq!(starts.len(), 4);
    assert!(starts.iter().all(|e| e["parallel"] == 4), "{starts:?}");
    let results: Vec<&str> = events
        .iter()
        .filter(|e| e["type"] == "tool_result")
        .map(|e| e["call_id"].as_str().unwrap())
        .collect();
    assert_eq!(results, ["r1", "r2", "r3", "r4"]);
}

#[test]
fn parallel_and_sequential_runs_give_the_model_the_same_results() {
    let run = |max_parallel_tools: usize| {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
        fs::write(dir.path().join("b.txt"), "beta\n").unwrap();
        let p = ScriptedProvider::new(vec![
            tool_response(vec![
                call("r1", "read", json!({"path": "a.txt"})),
                call("r2", "find", json!({"pattern": "zzz_nothing"})),
                call("r3", "read", json!({"path": "nope.txt"})),
                // Identical failing call: the loop guard must block it in both modes.
                call("r4", "read", json!({"path": "nope.txt"})),
                call("r5", "read", json!({"path": "."})),
            ]),
            text_response("done"),
        ]);
        let mut a = agent(
            dir.path(),
            &p,
            AgentConfig {
                persist: false,
                max_parallel_tools,
                ..Default::default()
            },
            PermissionPolicy::default(),
        );
        let r = a.run("x");
        (
            r.tool_calls,
            r.guard_interventions,
            tool_texts(a.messages()),
        )
    };
    let serial = run(1);
    let parallel = run(8);
    assert_eq!(serial, parallel);
    assert!(serial.2[3].1.contains("[whim:block]"), "{}", serial.2[3].1);
}

#[test]
fn writes_and_shell_commands_split_batches_and_keep_their_order() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("f.txt"), "old\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![
            call("r1", "read", json!({"path": "f.txt"})),
            call("r2", "find", json!({"pattern": "old"})),
            call(
                "e1",
                "edit",
                json!({"path": "f.txt", "old": "old", "new": "new"}),
            ),
            call("r3", "read", json!({"path": "f.txt"})),
            call("x1", "exec", json!({"cmd": "echo hi"})),
            call("r4", "read", json!({"path": "f.txt"})),
        ]),
        text_response("done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        // exec stays denied by the existing permission policy.
        PermissionPolicy::default(),
    );
    let r = a.run("change it");
    assert_eq!(r.status, Status::Completed);
    let texts = tool_texts(a.messages());
    let ids: Vec<&str> = texts.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["r1", "r2", "e1", "r3", "x1", "r4"]);
    assert!(texts[0].1.contains("old"));
    assert!(
        texts[3].1.contains("new"),
        "read after edit: {}",
        texts[3].1
    );
    assert!(texts[4].1.contains("permission denied"), "{}", texts[4].1);

    let events = run_events(&r);
    let parallel: Vec<(String, i64)> = events
        .iter()
        .filter(|e| e["type"] == "tool_start")
        .map(|e| {
            (
                e["call_id"].as_str().unwrap().to_string(),
                e["parallel"].as_i64().unwrap_or(1),
            )
        })
        .collect();
    // Only r1+r2 form a batch; every other call runs on its own.
    let expect: Vec<(String, i64)> = [("r1", 2), ("r2", 2), ("e1", 1), ("r3", 1), ("r4", 1)]
        .iter()
        .map(|(id, n)| (id.to_string(), *n))
        .collect();
    // x1 is refused by permissions inside the registry, after its tool_start.
    let without_exec: Vec<(String, i64)> =
        parallel.into_iter().filter(|(id, _)| id != "x1").collect();
    assert_eq!(without_exec, expect);
}

#[test]
fn ui_sees_start_and_end_in_call_order_for_a_batch() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
    fs::write(dir.path().join("b.txt"), "beta\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![
            call("r1", "read", json!({"path": "a.txt"})),
            call("r2", "read", json!({"path": "b.txt"})),
        ]),
        text_response("done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s = seen.clone();
    a.set_observer(Box::new(move |ev| match ev {
        UiEvent::ToolStart { args, .. } => s
            .lock()
            .unwrap()
            .push(format!("start {}", args["path"].as_str().unwrap())),
        UiEvent::ToolEnd { .. } => s.lock().unwrap().push("end".into()),
        _ => {}
    }));
    a.run("x");
    assert_eq!(
        *seen.lock().unwrap(),
        ["start a.txt", "end", "start b.txt", "end"]
    );
}

#[test]
fn loop_guard_stop_inside_a_batch_still_answers_every_call() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("readme.txt"), "hello\n").unwrap();
    let p = ScriptedProvider::new(vec![tool_response(
        (0..7)
            .map(|i| {
                call(
                    &format!("s{i}"),
                    "find",
                    json!({"pattern": format!("missing_{i}")}),
                )
            })
            .collect(),
    )]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let r = a.run("find things");
    assert_eq!(r.status, Status::LoopDetected);
    assert!(r.stop_reason.contains("search_streak"), "{}", r.stop_reason);
    assert_tool_calls_answered(a.messages());
    let texts = tool_texts(a.messages());
    assert_eq!(texts.len(), 7);
    assert!(texts[4].1.contains("[whim:stop]"), "{}", texts[4].1);
    // Calls after the stop had already run in the batch: their real (empty)
    // results are returned, without further loop-guard notices.
    assert!(!texts[5].1.contains("[whim:"), "{}", texts[5].1);
}

const EXPLAINED: &str = "The active environment is `prod`, so env/prod.json overrides the base.\n\n**api.prod.internal:8443**";

/// Round 1 of the head-to-head evaluation: on "return only X" tasks the model gave a
/// correct explanation around the value instead of the bare value.
#[test]
fn bare_answer_request_gets_one_restatement() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "x").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "read", json!({"path": "a.txt"}))]),
        text_response(EXPLAINED),
        text_response("  api.prod.internal:8443\n"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let notices = Arc::new(Mutex::new(Vec::<String>::new()));
    let n2 = notices.clone();
    a.set_observer(Box::new(move |ev| {
        if let UiEvent::Notice(n) = ev {
            n2.lock().unwrap().push(n.to_string());
        }
    }));
    let r = a.run("Which endpoint does the app use in prod? Return only the host:port.");
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.final_answer, "api.prod.internal:8443");
    assert!(r.answer_reformatted);
    assert_eq!(r.turns, 3);
    let reqs = p.requests.lock().unwrap();
    assert_eq!(reqs.len(), 3, "exactly one extra model call");
    assert_eq!(
        reqs[2].1, reqs[1].1,
        "same tool schemas, so a server prompt cache stays valid"
    );
    let last_user = reqs[2].0.last().unwrap();
    assert_eq!(last_user.role, Role::User);
    assert_eq!(
        last_user.content.as_deref(),
        Some(whim::answer_format::REFORMAT_PROMPT)
    );
    assert!(
        notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("restate"))
    );
    let events = load_events(r.events_path.as_ref().unwrap()).unwrap();
    assert!(events.iter().any(|e| {
        e["type"] == "answer_format_retry"
            && e["used"] == true
            && e["original"]
                .as_str()
                .unwrap()
                .contains("active environment")
    }));
    // The history ends with the restated answer, ready for a follow-up task.
    let last = a.messages().last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert_eq!(last.content.as_deref(), Some("api.prod.internal:8443"));
}

#[test]
fn restatement_that_calls_tools_keeps_the_original_answer() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        text_response(EXPLAINED),
        tool_response(vec![call("c1", "read", json!({"path": "a.txt"}))]),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("Return only the endpoint.");
    assert_eq!(r.status, Status::Completed);
    assert_eq!(r.final_answer, EXPLAINED);
    assert!(!r.answer_reformatted);
    let msgs = a.messages();
    let last = msgs.last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert_eq!(last.content.as_deref(), Some(EXPLAINED));
    assert!(
        !msgs.iter().any(|m| m
            .content
            .as_deref()
            .is_some_and(|c| c == whim::answer_format::REFORMAT_PROMPT)),
        "an unused follow-up is removed from the history"
    );
    assert_tool_calls_answered(msgs);
}

#[test]
fn no_restatement_when_not_needed_or_disabled() {
    // Bare answer already: one call.
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![text_response("api.prod.internal:8443")]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    assert!(!a.run("Return only the endpoint.").answer_reformatted);
    assert_eq!(p.requests.lock().unwrap().len(), 1);

    // Ordinary coding task with a multi-line summary: one call.
    let p = ScriptedProvider::new(vec![text_response(EXPLAINED)]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    a.run("Make the function return only even numbers.");
    assert_eq!(p.requests.lock().unwrap().len(), 1);

    // Disabled: one call.
    let p = ScriptedProvider::new(vec![text_response(EXPLAINED)]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            answer_format_retry: false,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
    );
    assert_eq!(a.run("Return only the endpoint.").final_answer, EXPLAINED);
    assert_eq!(p.requests.lock().unwrap().len(), 1);

    // No turns left: one call.
    let p = ScriptedProvider::new(vec![text_response(EXPLAINED)]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            max_turns: 1,
            ..Default::default()
        },
        PermissionPolicy::allow_all(),
    );
    a.run("Return only the endpoint.");
    assert_eq!(p.requests.lock().unwrap().len(), 1);
}

#[test]
fn an_edit_that_breaks_a_file_says_so_in_its_result() {
    let edit = |id, old, new| {
        tool_response(vec![call(
            id,
            "edit",
            json!({"path": "a.json", "old": old, "new": new}),
        )])
    };
    for on in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.json"), "{\"a\": 1}\n").unwrap();
        let p = ScriptedProvider::new(vec![
            edit("e1", "1}", "1,}"),
            edit("e2", "1,}", "2}"),
            text_response("done"),
        ]);
        let cfg = AgentConfig {
            syntax_check: on,
            verify_nudge: false,
            ..Default::default()
        };
        let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::default());
        let r = a.run("set a to 2");
        assert_eq!(r.status, Status::Completed);
        // Parsing is not a test.
        assert_eq!(r.verification.status, VerificationStatus::Unverified);
        let reqs = p.requests.lock().unwrap();
        let result = |i: usize| reqs[i].0.last().unwrap().content.clone().unwrap();
        assert_eq!(
            result(1).contains("does not parse now"),
            on,
            "{}",
            result(1)
        );
        assert_eq!(result(2).contains("parses again"), on, "{}", result(2));
        let logged = run_events(&r)
            .iter()
            .filter(|e| e["type"] == "syntax_check")
            .count();
        assert_eq!(logged, if on { 2 } else { 0 });
    }
}

#[test]
fn undo_covers_only_writes_that_happened_in_memory_sessions_too() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "v0\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call(
            "c1",
            "write",
            json!({"path": "a.txt", "content": "denied\n"}),
        )]),
        text_response("could not write"),
        tool_response(vec![call(
            "c2",
            "edit",
            json!({"path": "a.txt", "old": "v0", "new": "v1"}),
        )]),
        text_response("edited"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::new(Mode::Deny, Mode::Deny),
    );
    a.run("try to write");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "v0\n"
    );
    assert!(a.checkpoints().is_empty());
    assert!(a.undo(false).is_err());

    a.permissions.write = Mode::Allow;
    a.run("edit it");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "v1\n"
    );
    assert_eq!(a.checkpoints().len(), 1);
    let r = a.undo(false).unwrap();
    assert_eq!(r.task, "edit it");
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "v0\n"
    );
}

#[test]
fn repetition_stops_the_run_without_executing_tool_calls() {
    let dir = tempfile::tempdir().unwrap();
    let looping = format!(
        "I will fix it.\n{}",
        "Let me think again about the bug.\n".repeat(80)
    );
    let mut resp = tool_response(vec![call(
        "w1",
        "write",
        json!({"path": "x.txt", "content": "y"}),
    )]);
    resp.content = looping;
    resp.finish_reason = whim::provider::FINISH_REPETITION.into();
    let p = ScriptedProvider::new(vec![resp]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("fix the bug");
    assert_eq!(r.status, Status::Repetition);
    assert_eq!(r.tool_calls, 0);
    assert!(!dir.path().join("x.txt").exists());
    assert_eq!(
        r.final_answer,
        "I will fix it.\nLet me think again about the bug."
    );
    assert!(r.stop_reason.contains("repeated"), "{}", r.stop_reason);
    // The transcript stays valid: no assistant tool calls without results.
    let last = a.messages().last().unwrap();
    assert_eq!(last.role, Role::Assistant);
    assert!(last.tool_calls.is_empty());
}

fn request_tokens(req: &(Vec<whim::message::Message>, Vec<serde_json::Value>)) -> usize {
    whim::context::estimate_messages_tokens(&req.0) + whim::context::estimate_schema_tokens(&req.1)
}

#[test]
fn long_session_stays_within_the_context_budget() {
    let dir = tempfile::tempdir().unwrap();
    let mut script: Vec<ModelResponse> = (0..40)
        .map(|i| {
            tool_response(vec![call(
                &format!("c{i}"),
                "write",
                json!({"path": format!("f{i}.txt"), "content": format!("{i}\n").repeat(400)}),
            )])
        })
        .collect();
    script.push(text_response("all written"));
    let p = ScriptedProvider::new(script);
    let cfg = AgentConfig {
        max_turns: 60,
        persist: false,
        budget: whim::context::ContextBudget {
            max_tokens: 4_000,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::default());
    let r = a.run("write forty files");
    assert_eq!(r.status, Status::Completed, "{}", r.stop_reason);
    assert!(r.compactions > 0);
    assert!(fs::read_to_string(dir.path().join("f39.txt")).is_ok());
    let reqs = p.requests.lock().unwrap();
    let largest = reqs.iter().map(request_tokens).max().unwrap();
    assert!(largest <= 4_000, "largest request ~{largest} tokens");
    // History was cut, but the task and a retrievable record remain.
    let last = &reqs.last().unwrap().0;
    assert_eq!(last[1].content.as_deref(), Some("write forty files"));
    assert!(last.iter().any(|m| {
        m.content
            .as_deref()
            .is_some_and(|c| c.starts_with(whim::context::ELIDED_MARKER))
    }));
    assert_eq!(reqs.last().unwrap().1, reqs[0].1, "tools stay the same");
    assert_tool_calls_answered(last);
}

#[test]
fn context_overflow_error_compacts_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let mut script: Vec<Result<ModelResponse, ProviderError>> = (0..6)
        .map(|i| {
            Ok(tool_response(vec![call(
                &format!("c{i}"),
                "write",
                json!({"path": format!("f{i}.txt"), "content": "x".repeat(3000)}),
            )]))
        })
        .collect();
    script.push(Err(ProviderError::Http {
        status: 400,
        detail: r#"{"error":{"code":"context_length_exceeded","message":"maximum context length is 4096 tokens"}}"#.into(),
    }));
    script.push(Ok(text_response("done")));
    let p = ScriptedProvider::with_results(script);
    let cfg = AgentConfig {
        persist: false,
        budget: whim::context::ContextBudget {
            max_tokens: 100_000,
            ..Default::default()
        },
        ..Default::default()
    };
    let notices = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::default());
    let n2 = notices.clone();
    a.set_observer(Box::new(move |ev| {
        if let UiEvent::Notice(n) = ev {
            n2.lock().unwrap().push(n.to_string());
        }
    }));
    let r = a.run("write files");
    assert_eq!(r.status, Status::Completed, "{}", r.stop_reason);
    assert_eq!(r.final_answer, "done");
    let reqs = p.requests.lock().unwrap();
    let rejected = request_tokens(&reqs[6]);
    let retried = request_tokens(&reqs[7]);
    assert!(retried * 10 < rejected * 7, "{rejected} -> {retried}");
    assert_tool_calls_answered(&reqs[7].0);
    // The session learned a smaller budget from the failure.
    assert!(a.config.budget.max_tokens < 100_000);
    assert!(
        notices
            .lock()
            .unwrap()
            .iter()
            .any(|n| n.contains("too long"))
    );
}

#[test]
fn context_overflow_that_cannot_be_compacted_is_a_provider_error() {
    let dir = tempfile::tempdir().unwrap();
    let overflow = || {
        Err(ProviderError::Http {
            status: 400,
            detail: "the request exceeds the available context size".into(),
        })
    };
    let p = ScriptedProvider::with_results(vec![overflow(), overflow(), overflow()]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let r = a.run("hi");
    assert_eq!(r.status, Status::ProviderError);
    // Nothing to compact in a fresh session: no retry loop.
    assert_eq!(p.requests.lock().unwrap().len(), 1);
}

#[test]
fn summarize_history_replaces_the_conversation_and_keeps_a_record() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![call("c1", "read", json!({"path": "a.txt"}))]),
        text_response("a.txt says alpha"),
        text_response("- user asked what a.txt says\n- it says alpha"),
        text_response("next answer"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    assert_eq!(a.run("what does a.txt say?").status, Status::Completed);
    let before = a.messages().len();
    let rep = a.summarize_history(Some("file contents")).unwrap();
    assert_eq!(rep.elided_messages, before - 1);
    {
        let reqs = p.requests.lock().unwrap();
        // The summary request offers no tools and ends with the summary ask.
        assert!(reqs[2].1.is_empty());
        let ask = reqs[2].0.last().unwrap().content.clone().unwrap();
        assert!(
            ask.contains("summary") && ask.contains("file contents"),
            "{ask}"
        );
    }
    assert_eq!(a.messages().len(), 2);
    let summary = a.messages()[1].content.clone().unwrap();
    assert!(summary.starts_with(whim::agent::SUMMARY_MARKER));
    assert!(summary.contains("it says alpha") && summary.contains("read path=obs_"));

    // The next task joins the summary message so roles keep alternating.
    assert_eq!(a.run("and now?").final_answer, "next answer");
    let reqs = p.requests.lock().unwrap();
    let last = &reqs[3].0;
    assert_eq!(last.len(), 2);
    assert_eq!(last[1].role, Role::User);
    let joined = last[1].content.as_deref().unwrap();
    assert!(joined.contains("it says alpha") && joined.ends_with("and now?"));
    assert_eq!(reqs[3].1, reqs[0].1, "tools stay the same");
}

#[test]
fn reported_usage_calibrates_the_estimate() {
    let dir = tempfile::tempdir().unwrap();
    let mut first = tool_response(vec![call("c1", "find", json!({"pattern": "x"}))]);
    first.usage = Usage {
        prompt_tokens: 100_000,
        ..Default::default()
    };
    let p = ScriptedProvider::new(vec![first, text_response("ok")]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig {
            persist: false,
            ..Default::default()
        },
        PermissionPolicy::default(),
    );
    let raw = a.context_usage().estimated_tokens;
    a.run("go");
    let u = a.context_usage();
    assert!(u.scale > 1.0, "{}", u.scale);
    assert!(u.estimated_tokens > raw);
}

#[test]
fn malformed_tool_call_from_server_is_retried_not_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let bad = || {
        Err(ProviderError::Http {
            status: 500,
            detail: "Failed to parse tool call arguments as JSON: missing closing quote".into(),
        })
    };
    let p = ScriptedProvider::with_results(vec![
        bad(),
        Ok(tool_response(vec![call(
            "w1",
            "write",
            json!({"path": "a.txt", "content": "hi"}),
        )])),
        Ok(text_response("done")),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("write a.txt");
    assert_eq!(r.status, Status::Completed, "{r:?}");
    assert_eq!(fs::read_to_string(dir.path().join("a.txt")).unwrap(), "hi");
    // The model was told what happened before its second attempt.
    let reqs = p.requests.lock().unwrap();
    let note = reqs[1].0.last().unwrap();
    assert_eq!(note.role, Role::User);
    assert!(note.content.as_deref().unwrap().contains("not valid JSON"));
    drop(reqs);

    // A server that keeps rejecting stops after the retry budget.
    let p = ScriptedProvider::with_results(vec![bad(), bad(), bad(), Ok(text_response("x"))]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("again");
    assert_eq!(r.status, Status::ProviderError);
    assert_eq!(p.requests.lock().unwrap().len(), 3);
}

#[test]
fn tool_call_cut_off_by_max_tokens_is_not_replayed_as_invalid_json() {
    // llama.cpp parses the whole history and answers HTTP 500 when an earlier
    // call's arguments are not valid JSON, so a call cut off by max_tokens must
    // be replayed with valid arguments, and the model told why it failed.
    let dir = tempfile::tempdir().unwrap();
    let truncated = r#"{"path": "big.txt", "content": "line one\nline tw"#;
    let mut cut = tool_response(vec![ToolCall::from_raw("w1", "write", truncated)]);
    cut.finish_reason = "length".into();
    let p = ScriptedProvider::with_results(vec![
        Ok(cut),
        Ok(tool_response(vec![call(
            "w2",
            "write",
            json!({"path": "big.txt", "content": "line one\n"}),
        )])),
        Ok(text_response("done")),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("write big.txt");
    assert_eq!(r.status, Status::Completed, "{r:?}");
    let reqs = p.requests.lock().unwrap();
    let history = &reqs[1].0;
    let replayed = history
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .find(|c| c.id == "w1")
        .unwrap();
    assert_eq!(replayed.function.arguments, "{}");
    serde_json::from_str::<serde_json::Value>(&replayed.function.arguments).unwrap();
    let result = history
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("w1"))
        .unwrap();
    let text = result.content.as_deref().unwrap();
    assert!(text.contains("not valid JSON"), "{text}");
    assert!(text.contains("output token limit"), "{text}");
}

#[test]
fn text_reply_cut_off_by_max_tokens_is_continued_not_final() {
    // Real-model runs ended tasks on a reply like "Found the bugs! Bug 1: ..."
    // cut off by the output limit before the model made any change.
    let dir = tempfile::tempdir().unwrap();
    let mut cut = text_response("Found the bug: the loop skips");
    cut.finish_reason = "length".into();
    let p = ScriptedProvider::new(vec![cut, text_response("Fixed it.")]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("fix the bug");
    assert_eq!(r.status, Status::Completed, "{r:?}");
    assert_eq!(r.final_answer, "Fixed it.");
    let reqs = p.requests.lock().unwrap();
    let second = &reqs[1].0;
    let n = second.len();
    assert_eq!(second[n - 2].role, Role::Assistant);
    assert_eq!(
        second[n - 2].content.as_deref(),
        Some("Found the bug: the loop skips")
    );
    assert_eq!(second[n - 1].role, Role::User);
    assert!(
        second[n - 1]
            .content
            .as_deref()
            .unwrap()
            .contains("cut off by the output token limit"),
    );
}

#[test]
fn cut_off_reply_is_retried_once_with_a_raised_default_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut cut = tool_response(vec![ToolCall::from_raw(
        "w1",
        "write",
        r#"{"path": "a.txt", "content": "par"#,
    )]);
    cut.finish_reason = "length".into();
    let mut p = ScriptedProvider::new(vec![
        cut.clone(),
        tool_response(vec![call(
            "w2",
            "write",
            json!({"path": "a.txt", "content": "whole"}),
        )]),
        cut,
        text_response("done"),
    ]);
    p.raised_max_tokens = Some(4096);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let r = a.run("write a.txt");
    assert_eq!(r.status, Status::Completed, "{r:?}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "whole"
    );
    let reqs = p.requests.lock().unwrap();
    // The first cut-off reply is dropped and the identical prompt sent again.
    assert_eq!(reqs[0].0, reqs[1].0);
    // The limit is raised only once; the next cut-off is explained to the model.
    assert_eq!(
        reqs[3].0.last().unwrap().tool_call_id.as_deref(),
        Some("w1")
    );
}

#[test]
fn front_ends_get_a_diff_for_each_file_change() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), "one\ntwo\n").unwrap();
    let p = ScriptedProvider::new(vec![
        tool_response(vec![
            call(
                "1",
                "edit",
                json!({"path": "a.txt", "old": "two", "new": "2"}),
            ),
            call("2", "write", json!({"path": "b.txt", "content": "x\ny\n"})),
            call(
                "3",
                "edit",
                json!({"path": "a.txt", "old": "nope", "new": "2"}),
            ),
        ]),
        text_response("done"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::default(),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    a.set_observer(Box::new(move |ev| {
        if let UiEvent::FileChanged {
            path,
            created,
            diff,
        } = ev
        {
            let d = diff.unwrap();
            s2.lock()
                .unwrap()
                .push((path.to_string(), created, d.added, d.removed));
        }
    }));
    a.run("x");
    assert_eq!(
        *seen.lock().unwrap(),
        [("a.txt".into(), false, 1, 1), ("b.txt".into(), true, 2, 0)]
    );
}

#[cfg(unix)]
#[test]
fn files_changed_by_a_background_command_undo_verification() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("test.sh"), "exit 0\n").unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    let run = |background: &str, last: (&str, serde_json::Value)| {
        let p = ScriptedProvider::new(vec![
            tool_response(vec![
                call("1", "exec", json!({"cmd": background, "background": true})),
                call(
                    "2",
                    "write",
                    json!({"path": "a.txt", "content": background}),
                ),
                call("3", "exec", json!({"cmd": "sh test.sh"})),
                call("4", last.0, last.1),
            ]),
            text_response("done"),
        ]);
        let mut a = agent(
            dir.path(),
            &p,
            AgentConfig::default(),
            PermissionPolicy::allow_all(),
        );
        a.run("x").verification
    };
    // A quiet server leaves the test result standing.
    let v = run("sleep 30", ("job", json!({"id": "job1"})));
    assert_eq!(v.status, VerificationStatus::Verified, "{}", v.reason);

    // One that writes a source file after the tests passed does not. It writes
    // only once the call after the tests opens the pipe, so a slow machine
    // cannot put the file there before they run.
    let fifo = std::process::Command::new("mkfifo")
        .arg(dir.path().join(".git/go"))
        .status();
    assert!(fifo.unwrap().success());
    let v = run(
        "echo x > .git/go; echo x > gen.txt; sleep 30",
        ("exec", json!({"cmd": "cat .git/go"})),
    );
    assert_eq!(v.status, VerificationStatus::Unverified, "{}", v.reason);
    assert!(v.reason.contains("background"), "{}", v.reason);
}

/// Start `background`, wait for it with `job`, run `then`, and report.
#[cfg(unix)]
fn verification_beside(dir: &std::path::Path, background: &str, then: &[&str]) -> String {
    let mut calls = vec![call(
        "0",
        "exec",
        json!({"cmd": background, "background": true}),
    )];
    for (i, cmd) in then.iter().enumerate() {
        calls.push(call(&format!("{}", i + 1), "exec", json!({"cmd": cmd})));
    }
    let p = ScriptedProvider::new(vec![tool_response(calls), text_response("done")]);
    let cfg = AgentConfig::default();
    let mut a = agent(dir, &p, cfg, PermissionPolicy::allow_all());
    let v = a.run("x").verification;
    format!("{}: {}", v.status.as_str(), v.reason)
}

#[cfg(unix)]
#[test]
fn background_changes_during_another_command_are_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Each waits until the background command has written its file.
    fs::write(
        d.join("test.sh"),
        "touch .git/go; while [ ! -e gen.txt ]; do sleep 0.05; done\n",
    )
    .unwrap();
    fs::write(d.join("quick_test.sh"), "exit 0\n").unwrap();
    fs::create_dir(d.join(".git")).unwrap();
    let writer = "while [ ! -e .git/go ]; do sleep 0.05; done; echo x > gen.txt; sleep 30";
    let v = verification_beside(d, writer, &["sh test.sh"]);
    assert!(
        v.starts_with("unverified") && v.contains("background"),
        "{v}"
    );

    // A command that is known to only read does not hide the change either.
    fs::remove_file(d.join("gen.txt")).unwrap();
    fs::remove_file(d.join(".git/go")).unwrap();
    let fifo = std::process::Command::new("mkfifo")
        .args([d.join(".git/one"), d.join(".git/two")])
        .status();
    assert!(fifo.unwrap().success());
    let writer = "echo x > .git/one; echo x > gen.txt; echo x > .git/two; sleep 30";
    let v = verification_beside(
        d,
        writer,
        &["sh quick_test.sh", "cat .git/one && cat .git/two"],
    );
    assert!(
        v.starts_with("unverified") && v.contains("background"),
        "{v}"
    );
}

#[cfg(unix)]
#[test]
fn a_workspace_too_large_to_compare_is_not_verified_beside_a_background_command() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    fs::write(d.join("test.sh"), "exit 0\n").unwrap();
    for i in 0..20_100 {
        fs::File::create(d.join(format!("{i}.txt"))).unwrap();
    }
    let v = verification_beside(d, "sleep 30", &["sh test.sh"]);
    assert!(
        v.starts_with("unverified") && v.contains("too large"),
        "{v}"
    );
}

#[test]
fn a_call_that_failed_in_an_earlier_task_may_be_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let read = |id: &str| tool_response(vec![call(id, "read", json!({"path": "late.txt"}))]);
    let p = ScriptedProvider::new(vec![
        read("1"),
        text_response("missing"),
        read("2"),
        text_response("found"),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    a.run("read late.txt");
    fs::write(dir.path().join("late.txt"), "here now\n").unwrap();
    let r = a.run("I added it, try again");
    assert_eq!((r.status, r.guard_interventions), (Status::Completed, 0));
    let reqs = p.requests.lock().unwrap();
    let last = reqs[3].0.last().unwrap().content.as_deref().unwrap();
    assert!(last.contains("here now"), "{last}");
}

/// Passes when a.txt contains "good".
const CHECK: &str = if cfg!(windows) {
    "findstr good a.txt"
} else {
    "grep good a.txt"
};

fn write_a(id: &str, text: &str) -> ModelResponse {
    tool_response(vec![call(
        id,
        "write",
        json!({"path": "a.txt", "content": text}),
    )])
}

fn until(cmd: &str) -> AgentConfig {
    AgentConfig {
        until: Some(cmd.into()),
        ..Default::default()
    }
}

#[test]
fn a_failing_check_sends_the_model_back_to_work() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![
        write_a("1", "bad\n"),
        text_response("All done."),
        write_a("2", "good\n"),
        text_response("Fixed."),
    ]);
    // The user's own command runs even though the model may run none.
    let perms = PermissionPolicy::new(Mode::Deny, Mode::Allow);
    let mut a = agent(dir.path(), &p, until(CHECK), perms);
    let r = a.run("fix a.txt");
    assert_eq!(r.status, Status::Completed, "{}", r.stop_reason);
    assert_eq!(r.final_answer, "Fixed.");
    assert_eq!(r.verification.status, VerificationStatus::Verified);
    let check = r.check.unwrap();
    assert_eq!((check.runs, check.passed), (2, true));
    let reqs = p.requests.lock().unwrap();
    assert_eq!(reqs.len(), 4, "a passing check costs no model turn");
    let last = reqs[2].0.last().unwrap();
    assert_eq!(last.role, Role::User);
    let text = last.content.as_deref().unwrap();
    assert!(text.contains(CHECK) && text.contains("exit 1"), "{text}");
    drop(reqs);
    // One task, so one undo takes back every attempt.
    a.undo(false).unwrap();
    assert!(!dir.path().join("a.txt").exists());
}

#[test]
fn a_check_that_never_passes_ends_the_task() {
    let dir = tempfile::tempdir().unwrap();
    // No file changes: stop after the third identical result.
    let p = ScriptedProvider::new((0..10).map(|_| text_response("Done!")).collect());
    let mut a = agent(dir.path(), &p, until(CHECK), PermissionPolicy::allow_all());
    let r = a.run("fix a.txt");
    assert_eq!(r.status, Status::CheckFailed);
    assert_eq!(r.verification.status, VerificationStatus::Failed);
    assert_eq!(r.check.unwrap().runs, 3);
    assert_eq!(r.final_answer, "Done!");

    // The turn limit still applies.
    let p = ScriptedProvider::new(vec![text_response("Done!"), text_response("Done!")]);
    let cfg = AgentConfig {
        max_turns: 1,
        ..until(CHECK)
    };
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::allow_all());
    let r = a.run("fix a.txt");
    assert_eq!((r.status, r.turns), (Status::CheckFailed, 1));
}

#[test]
fn a_fix_on_the_last_turn_is_still_checked() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![write_a("1", "good\n")]);
    let cfg = AgentConfig {
        max_turns: 1,
        ..until(CHECK)
    };
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::allow_all());
    let r = a.run("fix a.txt");
    assert_eq!(r.status, Status::Completed);
    assert!(r.check.unwrap().passed);
}

#[test]
fn planning_runs_no_check_and_results_without_one_do_not_mention_it() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![text_response("plan"), text_response("hi")]);
    let mut a = agent(dir.path(), &p, until(CHECK), PermissionPolicy::allow_all());
    assert_eq!(a.plan("think").status, Status::Completed);
    a.config.until = None;
    let r = serde_json::to_value(a.run("hello")).unwrap();
    assert_eq!(r.get("check"), None);
}

fn png(dir: &std::path::Path) -> whim::image::Image {
    let path = dir.join("shot.png");
    fs::write(&path, b"\x89PNG\r\n\x1a\nrest").unwrap();
    whim::image::Image::load(&path).unwrap()
}

#[test]
fn images_survive_resume_and_fork_without_bloating_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![text_response("a button")]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    let image = png(dir.path());
    a.attach_image(image.clone()).unwrap();
    a.run("what is this?");
    let sent = p.requests.lock().unwrap()[0].0.last().unwrap().clone();
    assert_eq!(sent.images, std::slice::from_ref(&image));
    let id = a.session_id().to_string();
    let session = |id: &str| a.workspace().root().join(".whim/sessions").join(id);
    let saved = fs::read_to_string(session(&id).join("transcript.json")).unwrap();
    assert!(saved.contains("shot.png") && !saved.contains("iVBOR"));

    let fork = whim::agent::fork_session(a.workspace(), &id).unwrap();
    let resume = |id: &str| {
        let p = ScriptedProvider::new(vec![]);
        Agent::resume(
            dir.path(),
            Box::new(p),
            AgentConfig::default(),
            PermissionPolicy::allow_all(),
            Redactor::default(),
            id,
        )
        .unwrap()
    };
    for id in [&id, &fork] {
        assert_eq!(
            resume(id).messages()[1].images,
            std::slice::from_ref(&image)
        );
    }
    fs::remove_dir_all(session(&fork).join("images")).unwrap();
    let m = resume(&fork).messages()[1].clone();
    assert!(m.images.is_empty());
    assert!(m.content.unwrap().contains("no longer available"));
}

#[test]
fn a_refused_image_does_not_break_the_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::with_results(vec![
        Err(ProviderError::Http {
            status: 404,
            detail: "No endpoints found that support image input".into(),
        }),
        Ok(text_response("hello")),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    a.attach_image(png(dir.path())).unwrap();
    assert_eq!(a.run("look").status, Status::ProviderError);
    assert_eq!(a.run("hi").status, Status::Completed);
    let reqs = p.requests.lock().unwrap();
    assert!(reqs[1].0.iter().all(|m| m.images.is_empty()));
}

#[test]
fn a_busy_server_does_not_cost_the_image() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::with_results(vec![
        Err(ProviderError::Http {
            status: 503,
            detail: "image service temporarily unavailable".into(),
        }),
        Ok(text_response("a button")),
    ]);
    let mut a = agent(
        dir.path(),
        &p,
        AgentConfig::default(),
        PermissionPolicy::allow_all(),
    );
    a.attach_image(png(dir.path())).unwrap();
    assert_eq!(a.run("look").status, Status::ProviderError);
    assert_eq!(a.run("again").status, Status::Completed);
    let reqs = p.requests.lock().unwrap();
    assert!(reqs[1].0.iter().any(|m| !m.images.is_empty()));
}

#[test]
fn a_check_that_fails_after_the_last_turn_is_reported() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(vec![write_a("1", "bad\n")]);
    let cfg = AgentConfig {
        max_turns: 1,
        ..until(CHECK)
    };
    let mut a = agent(dir.path(), &p, cfg, PermissionPolicy::allow_all());
    let r = a.run("fix a.txt");
    assert_eq!(r.status, Status::CheckFailed, "{}", r.stop_reason);
    assert!(!r.check.unwrap().passed);
}

#[test]
fn a_deny_rule_stops_a_check_set_through_the_library() {
    let dir = tempfile::tempdir().unwrap();
    // One run ends with an answer, the other at the turn limit.
    for reply in [text_response("Done."), write_a("1", "good\n")] {
        let p = ScriptedProvider::new(vec![reply]);
        let cfg = AgentConfig {
            max_turns: 1,
            ..until("echo ran> ran.txt")
        };
        let rules = whim::command_rules::CommandRules::new(&[], &["echo"]).unwrap();
        let perms = PermissionPolicy::allow_all().with_rules(rules);
        let r = agent(dir.path(), &p, cfg, perms).run("go");
        assert_eq!(r.status, Status::CheckFailed);
        assert!(r.stop_reason.contains("denied"), "{}", r.stop_reason);
        assert_eq!(r.check.unwrap().runs, 0);
        assert!(!dir.path().join("ran.txt").exists());
    }
}

#[test]
fn a_secret_in_the_check_is_not_sent_to_the_model() {
    let dir = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new((0..4).map(|_| text_response("Done.")).collect());
    let mut a = Agent::new(
        dir.path(),
        Box::new(p.clone()),
        until(&format!("{CHECK} hunter2-secret")),
        PermissionPolicy::allow_all(),
        Redactor::new(["hunter2-secret".to_string()]),
    )
    .unwrap();
    assert_eq!(a.run("go").status, Status::CheckFailed);
    let reqs = p.requests.lock().unwrap();
    let note = reqs[1].0.last().unwrap().content.as_deref().unwrap();
    assert!(note.contains("the user's check"), "{note}");
    assert!(!note.contains("hunter2-secret"), "{note}");
}
