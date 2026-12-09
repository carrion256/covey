use std::process::Command;

use covey::{
    ClaimSubtaskReq, CompleteMetaTaskReq, CompletionPolicy, Covey, CoveyError,
    CreateWorkSubtaskReq, EventPayload, EventType, FinishSubtaskReq, MetaTaskState,
    RegisterSessionReq, ReopenMetaTaskReq, ReopenSubtaskReq, RetireSubtaskReq, SessionRole,
    SubmitMetaTaskReq, SubtaskPriority, SubtaskState, SubtaskTitle, SyncSubtasksReq,
    UpdateSubtaskReq,
};
use serde_json::Value;
use tempfile::TempDir;
use uuid::Uuid;

fn key(prefix: &str) -> String {
    format!("{prefix}-{}", Uuid::new_v4().simple())
}

struct Rig {
    _dir: TempDir,
    covey: Covey,
    orch: String,
    exec: String,
}

impl Rig {
    fn new() -> Self {
        let dir = TempDir::new().expect("tempdir");
        let db_path = dir.path().join("covey.db");
        let covey = Covey::open(&db_path).expect("open covey");
        let orch = covey
            .register_session(
                RegisterSessionReq::try_from_raw_parts(
                    "todo-orch",
                    "inst-1",
                    SessionRole::Orchestrator,
                    key("reg-orch"),
                )
                .expect("valid req"),
            )
            .expect("register orch")
            .session_token
            .to_string();
        let exec = covey
            .register_session(
                RegisterSessionReq::try_from_raw_parts(
                    "todo-exec",
                    "inst-2",
                    SessionRole::Executor,
                    key("reg-exec"),
                )
                .expect("valid req"),
            )
            .expect("register exec")
            .session_token
            .to_string();
        Self {
            _dir: dir,
            covey,
            orch,
            exec,
        }
    }

    fn submit(&self, prompt: &str, titles: &[&str]) -> (String, Vec<String>) {
        let mut req =
            SubmitMetaTaskReq::try_from_raw_parts(&self.orch, prompt, key("submit")).expect("req");
        if !titles.is_empty() {
            let parsed: Vec<_> = titles
                .iter()
                .map(|t| SubtaskTitle::parse((*t).to_owned()).expect("title"))
                .collect();
            req = req.with_subtask_titles(parsed);
        }
        let sub = self
            .covey
            .submit_meta_task_reporting(req)
            .expect("submit meta");
        let ids = sub
            .subtasks
            .into_iter()
            .map(|s| s.subtask_id.to_string())
            .collect();
        (sub.meta_task_id, ids)
    }

    fn finish_subtask(&self, subtask_id: &str) {
        let claim = self
            .covey
            .claim_subtask(
                ClaimSubtaskReq::try_from_raw_parts(&self.exec, subtask_id, 60_000, key("claim"))
                    .expect("claim req")
                    .with_start(true),
            )
            .expect("claim+start");
        let _ = self
            .covey
            .finish_subtask(
                FinishSubtaskReq::try_from_raw_parts(
                    &self.exec,
                    claim.claim_id,
                    claim.fence_seq.get(),
                    None,
                    "done",
                    key("finish"),
                )
                .expect("finish req"),
            )
            .expect("finish");
    }
}

#[test]
fn subtask_update_renames_and_reprioritizes_direct_work_and_refuses_governed_or_terminal() {
    let rig = Rig::new();
    let (meta_id, ids) = rig.submit("update test", &["Original title"]);
    let direct_id = &ids[0];

    let updated = rig
        .covey
        .update_subtask(
            UpdateSubtaskReq::try_from_raw_parts(&rig.orch, direct_id, key("upd-1"))
                .expect("req")
                .with_title(SubtaskTitle::parse("Renamed title").expect("title"))
                .with_priority(SubtaskPriority::parse(7).expect("prio")),
        )
        .expect("update direct subtask");
    assert_eq!(updated.title.as_str(), "Renamed title");
    assert_eq!(updated.priority.get(), 7);

    // Governed subtask is refused.
    let reviewed_id = rig
        .covey
        .create_work_subtask(
            CreateWorkSubtaskReq::try_from_raw_parts(
                &rig.orch,
                &meta_id,
                None,
                "Governed step",
                10,
                CompletionPolicy::Reviewed,
                "default",
                key("create-rev"),
            )
            .expect("req"),
        )
        .expect("create reviewed");
    let err = rig
        .covey
        .update_subtask(
            UpdateSubtaskReq::try_from_raw_parts(&rig.orch, &reviewed_id, key("upd-rev"))
                .expect("req")
                .with_priority(SubtaskPriority::parse(5).expect("prio")),
        )
        .expect_err("governed subtask must be refused");
    assert!(matches!(
        err,
        CoveyError::CompletionPolicyViolation {
            policy: CompletionPolicy::Reviewed,
            ..
        }
    ));

    // Terminal subtask is refused.
    rig.finish_subtask(direct_id);
    let err = rig
        .covey
        .update_subtask(
            UpdateSubtaskReq::try_from_raw_parts(&rig.orch, direct_id, key("upd-done"))
                .expect("req")
                .with_priority(SubtaskPriority::parse(3).expect("prio")),
        )
        .expect_err("completed subtask must be refused");
    assert!(matches!(err, CoveyError::IllegalTransition { .. }));
}

#[test]
fn subtask_reopen_restores_completed_direct_subtask_and_auto_reopens_parent_meta_task() {
    let rig = Rig::new();
    let (meta_id, ids) = rig.submit("reopen test", &["Step one"]);
    let subtask_id = &ids[0];

    rig.finish_subtask(subtask_id);
    let closed = rig.covey.meta_task_status(&meta_id).expect("status");
    assert_eq!(closed.meta_task().state(), MetaTaskState::Completed);

    let reopened = rig
        .covey
        .reopen_subtask(
            ReopenSubtaskReq::try_from_raw_parts(&rig.orch, subtask_id, key("reopen-st"))
                .expect("req"),
        )
        .expect("reopen subtask");
    assert_eq!(reopened.state(), SubtaskState::Available);

    let parent = rig.covey.meta_task_status(&meta_id).expect("parent status");
    assert_eq!(parent.meta_task().state(), MetaTaskState::Active);
    assert_eq!(parent.meta_task().closure, None);

    // Reopened subtask is claimable and finishable again.
    rig.finish_subtask(subtask_id);
    assert_eq!(
        rig.covey
            .meta_task_status(&meta_id)
            .expect("status")
            .meta_task()
            .state(),
        MetaTaskState::Completed
    );

    // Reopening a retired (abandoned) direct subtask also works.
    let (meta2, ids2) = rig.submit("retire then reopen", &["Retirable"]);
    rig.covey
        .retire_subtask(
            RetireSubtaskReq::try_from_raw_parts(&rig.orch, &ids2[0], key("retire")).expect("req"),
        )
        .expect("retire");
    let reopened2 = rig
        .covey
        .reopen_subtask(
            ReopenSubtaskReq::try_from_raw_parts(&rig.orch, &ids2[0], key("reopen-2"))
                .expect("req"),
        )
        .expect("reopen abandoned");
    assert_eq!(reopened2.state(), SubtaskState::Available);
    assert_eq!(
        rig.covey
            .meta_task_status(&meta2)
            .expect("status")
            .meta_task()
            .state(),
        MetaTaskState::Active
    );
}

#[test]
fn meta_reopen_reopens_completed_direct_task_and_refuses_cancelled_or_governed() {
    let rig = Rig::new();
    let (meta_id, _) = rig.submit("childless task", &[]);
    rig.covey
        .complete_meta_task(
            CompleteMetaTaskReq::try_from_raw_parts(&rig.orch, &meta_id, key("comp")).expect("req"),
        )
        .expect("complete");

    let summary = rig
        .covey
        .reopen_meta_task(
            ReopenMetaTaskReq::try_from_raw_parts(&rig.orch, &meta_id, key("reopen-meta"))
                .expect("req"),
        )
        .expect("reopen meta");
    assert_eq!(summary.state(), MetaTaskState::Planning);
    assert_eq!(summary.closure(), None);

    // Can now add new direct work after reopen.
    rig.covey
        .create_work_subtask(
            CreateWorkSubtaskReq::try_from_raw_parts(
                &rig.orch,
                &meta_id,
                None,
                "Follow-up step",
                10,
                CompletionPolicy::Direct,
                "default",
                key("add-after-reopen"),
            )
            .expect("req"),
        )
        .expect("create after reopen");

    // Cancelled meta task cannot be reopened.
    let (cancelled_id, _) = rig.submit("cancel me", &[]);
    rig.covey
        .cancel_meta_task(
            covey::CancelMetaTaskReq::try_from_raw_parts(&rig.orch, &cancelled_id, key("cancel"))
                .expect("req"),
        )
        .expect("cancel");
    let err = rig
        .covey
        .reopen_meta_task(
            ReopenMetaTaskReq::try_from_raw_parts(&rig.orch, &cancelled_id, key("reopen-cancel"))
                .expect("req"),
        )
        .expect_err("cancelled task must not reopen");
    assert!(matches!(err, CoveyError::IllegalTransition { .. }));

    // Meta task with a governed subtask cannot be reopened.
    let (gov_meta, _) = rig.submit("governed task", &[]);
    let gov_sub = rig
        .covey
        .create_work_subtask(
            CreateWorkSubtaskReq::try_from_raw_parts(
                &rig.orch,
                &gov_meta,
                None,
                "Canonical step",
                10,
                CompletionPolicy::CanonicalApply,
                "default",
                key("create-gov"),
            )
            .expect("req"),
        )
        .expect("create canonical");
    // Settle the governed subtask via retire (moves to abandoned, auto-completing meta_task).
    rig.covey
        .retire_subtask(
            RetireSubtaskReq::try_from_raw_parts(&rig.orch, &gov_sub, key("retire-gov"))
                .expect("req"),
        )
        .expect("retire gov");
    let err = rig
        .covey
        .reopen_meta_task(
            ReopenMetaTaskReq::try_from_raw_parts(&rig.orch, &gov_meta, key("reopen-gov"))
                .expect("req"),
        )
        .expect_err("governed meta task must not reopen");
    assert!(matches!(
        err,
        CoveyError::CompletionPolicyViolation {
            policy: CompletionPolicy::CanonicalApply,
            ..
        }
    ));
}

#[test]
fn subtask_sync_atomically_revises_reprioritizes_respects_held_claims_and_reopens_on_flag() {
    let rig = Rig::new();
    let (meta_id, ids) = rig.submit("sync test", &["Old A", "Keep B", "Held C"]);
    // Claim Held C so sync must not steal it.
    let held = rig
        .covey
        .claim_subtask(
            ClaimSubtaskReq::try_from_raw_parts(&rig.exec, &ids[2], 60_000, key("claim-held"))
                .expect("req")
                .with_start(true),
        )
        .expect("claim held");

    let res = rig
        .covey
        .sync_subtasks(
            SyncSubtasksReq::try_from_raw_parts(
                &rig.orch,
                &meta_id,
                vec!["New First".to_owned(), "Keep B".to_owned()],
                key("sync-1"),
            )
            .expect("req"),
        )
        .expect("sync");

    assert!(!res.reopened);
    assert_eq!(res.created.len(), 1);
    assert_eq!(res.created[0].title.as_str(), "New First");
    assert_eq!(res.updated.len(), 1, "Keep B priority updated to 2");
    assert_eq!(res.updated[0].as_str(), ids[1]);
    assert_eq!(res.retired.len(), 1, "Old A retired");
    assert_eq!(res.retired[0].as_str(), ids[0]);
    assert_eq!(res.skipped_held.len(), 1, "Held C left intact");
    assert_eq!(res.skipped_held[0].as_str(), ids[2]);

    // Release Held C so `rig.exec` is free for the later meta3 check.
    rig.covey
        .release_claim(
            covey::ReleaseClaimReq::try_from_raw_parts(
                &rig.exec,
                held.claim_id,
                held.fence_seq.get(),
                key("release-held"),
            )
            .expect("release req"),
        )
        .expect("release held");

    // Replacing every open item in one sync must NOT auto-complete the meta task mid-tx.
    let (meta2, ids2) = rig.submit("replace all", &["Only Old"]);
    let res2 = rig
        .covey
        .sync_subtasks(
            SyncSubtasksReq::try_from_raw_parts(
                &rig.orch,
                &meta2,
                vec!["Fresh One".to_owned(), "Fresh Two".to_owned()],
                key("sync-replace"),
            )
            .expect("req"),
        )
        .expect("replace all");
    assert_eq!(res2.created.len(), 2);
    assert_eq!(res2.retired.len(), 1);
    assert_eq!(res2.retired[0].as_str(), ids2[0]);
    assert_eq!(
        rig.covey
            .meta_task_status(&meta2)
            .expect("status")
            .meta_task()
            .state(),
        MetaTaskState::Active
    );

    // Syncing a completed direct task refuses without reopen=true and succeeds with reopen=true.
    let (meta3, ids3) = rig.submit("done then sync", &["Step"]);
    rig.finish_subtask(&ids3[0]);
    let err = rig
        .covey
        .sync_subtasks(
            SyncSubtasksReq::try_from_raw_parts(
                &rig.orch,
                &meta3,
                vec!["Turn 2 step".to_owned()],
                key("sync-closed-no-reopen"),
            )
            .expect("req"),
        )
        .expect_err("closed without --reopen must fail");
    assert!(matches!(err, CoveyError::MetaTaskUnavailable { .. }));

    let reopened_sync = rig
        .covey
        .sync_subtasks(
            SyncSubtasksReq::try_from_raw_parts(
                &rig.orch,
                &meta3,
                vec!["Turn 2 step".to_owned()],
                key("sync-closed-reopen"),
            )
            .expect("req")
            .with_reopen(true),
        )
        .expect("sync with reopen");
    assert!(reopened_sync.reopened);
    assert_eq!(reopened_sync.created.len(), 1);
    assert_eq!(
        rig.covey
            .meta_task_status(&meta3)
            .expect("status")
            .meta_task()
            .state(),
        MetaTaskState::Active
    );
}

#[test]
fn cli_round_trip_and_typed_event_decoding_cover_all_new_verbs() {
    let dir = TempDir::new().expect("tempdir");
    let db = dir.path().join("covey.db");
    let bin = env!("CARGO_BIN_EXE_covey");
    let run = |args: &[&str]| -> Value {
        let out = Command::new(bin)
            .arg("--db")
            .arg(&db)
            .arg("--json")
            .args(args)
            .output()
            .expect("run covey");
        assert!(
            out.status.success(),
            "covey {:?} failed: stdout={} stderr={}",
            args,
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).expect("valid json");
        assert_eq!(parsed["ok"], true);
        parsed["data"].clone()
    };

    let filed = run(&[
        "--as",
        "cli-user",
        "meta",
        "submit",
        "--prompt-text",
        "cli todo flow",
        "--subtask-title",
        "First",
    ]);
    let sub_id = filed["subtasks"][0]["subtask_id"]
        .as_str()
        .expect("subtask id")
        .to_owned();

    let upd = run(&[
        "--as",
        "cli-user",
        "subtask",
        "update",
        "--subtask-id",
        &sub_id,
        "--title",
        "First refined",
        "--priority",
        "5",
    ]);
    assert_eq!(upd["title"], "First refined");
    assert_eq!(upd["priority"], 5);

    let claim = run(&[
        "--as",
        "cli-user",
        "subtask",
        "claim",
        "--subtask-id",
        &sub_id,
        "--start",
    ]);
    run(&[
        "--as",
        "cli-user",
        "subtask",
        "finish",
        "--claim-id",
        claim["claim_id"].as_str().expect("claim_id"),
        "--fence-seq",
        &claim["fence_seq"].to_string(),
        "--summary",
        "done",
    ]);

    let reopened = run(&[
        "--as",
        "cli-user",
        "subtask",
        "reopen",
        "--subtask-id",
        &sub_id,
    ]);
    assert_eq!(reopened["state"], "available");

    let synced = run(&[
        "--as",
        "cli-user",
        "subtask",
        "sync",
        "--handle",
        "1",
        "--title",
        "First refined",
        "--title",
        "Second",
    ]);
    assert_eq!(synced["created"].as_array().expect("created").len(), 1);

    // Every emitted event decodes cleanly into its typed variant.
    let events = run(&[
        "events",
        "list",
        "--after-seq",
        "0",
        "--limit",
        "100",
        "--typed",
    ]);
    assert_eq!(events["decode_error_count"], 0);
    let types: Vec<&str> = events["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|item| item["event"]["event_type"].as_str())
        .collect();
    assert!(types.contains(&"subtask_updated"));
    assert!(types.contains(&"meta_task_reopened"));
    assert!(types.contains(&"subtask_reopened"));

    // Verify library-level Event::typed() round-trip too.
    let store = Covey::open(&db).expect("open");
    let raw_events = store.fetch_events(0, 100).expect("events");
    let mut saw_updated = false;
    let mut saw_reopened = false;
    let mut saw_meta_reopened = false;
    for ev in raw_events {
        let typed = ev.typed().expect("every event decodes cleanly");
        match typed.payload {
            EventPayload::SubtaskUpdated(_) => saw_updated = true,
            EventPayload::SubtaskReopened(_) => saw_reopened = true,
            EventPayload::MetaTaskReopened(_) => saw_meta_reopened = true,
            _ => {}
        }
        assert_eq!(typed.payload.event_type(), ev.event_type());
        if ev.event_type() == EventType::SubtaskUpdated {
            assert_eq!(typed.payload.object_type(), covey::ObjectType::Subtask);
        }
    }
    assert!(saw_updated && saw_reopened && saw_meta_reopened);
}
