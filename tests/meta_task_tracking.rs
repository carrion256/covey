//! Typed meta-task tracking: typed fields, dedupe, supersede, completion,
//! annotations, discovery pages, handles, and the refresh rules.
//!
//! Every case drives the library API against a disposable store, so the
//! assertions describe what a caller observes: the status view, a discovery
//! row, and the typed event payload recorded for the same mutation.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use covey::{
    AnnotateMetaTaskReq, CancelMetaTaskReq, CompleteMetaTaskReq, CompletionPolicy, Covey,
    CoveyError, CreateSubtaskRequest, CreateWorkSubtaskReq, DueDate, Event, EventPayload,
    EventType, FieldChange, ManualClock, MetaTaskAnnotationChange, MetaTaskAnnotationValue,
    MetaTaskClosure, MetaTaskDedupeKey, MetaTaskHandle, MetaTaskId, MetaTaskListQuery,
    MetaTaskListState, MetaTaskSort, MetaTaskSourceLinkDraft, MetaTaskState, MetaTaskStatus,
    MetaTaskSummary, MetaTaskTitle, MetaTaskUrgency, RegisterSessionReq, SessionRole,
    SubmitMetaTaskReq, SubtaskTitle, UpdateMetaTaskReq,
};
use rstest::rstest;
use rusqlite::Connection;
use tempfile::TempDir;

const NOW_MS: i64 = 1_700_000_000_000;
const THREAD_ID: &str = "intake-thread-1";
const RECEIVED_AT: &str = "2026-11-06T04:11:02Z";
const SOURCE_PATH: &str = "/data/intake/2026-11-06/orders.md";

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

fn id_key(label: &str) -> String {
    format!("{label}-{}", NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

fn parsed_id(value: &str) -> MetaTaskId {
    MetaTaskId::parse(value.to_owned()).expect("valid meta task id")
}

fn register_with_principal(covey: &Covey, principal: &str, role: SessionRole) -> String {
    covey
        .register_session(
            RegisterSessionReq::try_from_raw_parts(
                principal,
                format!("{principal}-instance"),
                role,
                id_key("register-session"),
            )
            .expect("valid session registration request"),
        )
        .expect("register session")
        .session_token
        .to_string()
}

fn register(covey: &Covey, label: &str, role: SessionRole) -> String {
    register_with_principal(covey, &format!("{label}-{}", id_key("principal")), role)
}

fn submitted_link(path: &str) -> MetaTaskSourceLinkDraft {
    MetaTaskSourceLinkDraft::submitted(THREAD_ID, RECEIVED_AT, path, None)
        .expect("valid submitted source link")
}

fn ids(page: &[MetaTaskSummary]) -> Vec<String> {
    page.iter()
        .map(|row| row.meta_task_id().as_str().to_owned())
        .collect()
}

struct Rig {
    _dir: TempDir,
    db_path: PathBuf,
    covey: Covey,
    clock: Arc<ManualClock>,
    orchestrator: String,
}

impl Rig {
    fn new() -> Self {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("covey.db");
        let clock = Arc::new(ManualClock::new(NOW_MS));
        let covey = Covey::open_with_clock(&db_path, clock.clone()).expect("open");
        let orchestrator = register(&covey, "orchestrator", SessionRole::Orchestrator);
        Self {
            _dir: dir,
            db_path,
            covey,
            clock,
            orchestrator,
        }
    }

    fn request(&self) -> SubmitMetaTaskReq {
        SubmitMetaTaskReq::try_from_raw_parts(
            self.orchestrator.clone(),
            "typed meta task",
            id_key("submit-meta"),
        )
        .expect("valid submit-meta-task request")
    }

    fn submit(&self, request: SubmitMetaTaskReq) -> covey::MetaTaskSubmission {
        self.covey
            .submit_meta_task_reporting(request)
            .expect("submit meta task")
    }

    fn submit_id(&self, request: SubmitMetaTaskReq) -> String {
        self.submit(request).meta_task_id
    }

    fn complete_request(&self, meta_task_id: &str) -> CompleteMetaTaskReq {
        CompleteMetaTaskReq::try_from_raw_parts(
            self.orchestrator.clone(),
            meta_task_id,
            id_key("complete-meta"),
        )
        .expect("valid complete-meta-task request")
    }

    fn cancel_request(&self, meta_task_id: &str) -> CancelMetaTaskReq {
        CancelMetaTaskReq::try_from_raw_parts(
            self.orchestrator.clone(),
            meta_task_id,
            id_key("cancel-meta"),
        )
        .expect("valid cancel-meta-task request")
    }

    fn annotate(&self, meta_task_id: &str, change: MetaTaskAnnotationChange) -> covey::Result<()> {
        self.covey.annotate_meta_task(
            AnnotateMetaTaskReq::try_from_raw_parts(
                self.orchestrator.clone(),
                meta_task_id,
                change,
                id_key("annotate-meta"),
            )
            .expect("valid annotate-meta-task request"),
        )
    }

    fn update_request(&self, meta_task_id: &str) -> UpdateMetaTaskReq {
        UpdateMetaTaskReq::try_from_raw_parts(
            self.orchestrator.clone(),
            meta_task_id,
            id_key("update-meta"),
        )
        .expect("valid update-meta-task request")
    }

    fn status(&self, meta_task_id: &str) -> MetaTaskStatus {
        self.covey
            .meta_task_status(meta_task_id)
            .expect("meta task status")
    }

    fn list(&self, query: MetaTaskListQuery) -> Vec<MetaTaskSummary> {
        self.covey
            .list_meta_tasks_with(&query)
            .expect("list meta tasks")
    }

    fn work_request(&self, meta_task_id: &str) -> CreateWorkSubtaskReq {
        CreateWorkSubtaskReq::try_from_raw_parts(
            self.orchestrator.clone(),
            meta_task_id,
            None,
            "tracked work",
            1,
            CompletionPolicy::Direct,
            "default",
            id_key("create-work"),
        )
        .expect("valid work request")
    }

    fn create_subtask(&self, meta_task_id: &str) -> String {
        self.covey
            .create_work_subtask(self.work_request(meta_task_id))
            .expect("create work")
    }

    fn events_of(&self, meta_task_id: &str, event_type: EventType) -> Vec<Event> {
        self.covey
            .fetch_events(0, 1_000)
            .expect("fetch events")
            .into_iter()
            .filter(|event| event.object_id() == meta_task_id && event.event_type() == event_type)
            .collect()
    }

    /// The closure carried by the one cancellation event of a meta task.
    fn cancelled_event_closure(&self, meta_task_id: &str) -> Option<MetaTaskClosure> {
        let events = self.events_of(meta_task_id, EventType::MetaTaskCancelled);
        assert_eq!(events.len(), 1, "exactly one cancellation event");
        match events[0]
            .typed()
            .expect("typed cancellation payload")
            .payload
        {
            EventPayload::MetaTaskCancelled(request) => request.closure,
            other => panic!("unexpected cancellation payload: {other:?}"),
        }
    }

    fn table_count(&self, table: &str) -> i64 {
        let connection = Connection::open(&self.db_path).expect("open database");
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count rows")
    }

    /// Rows the store holds for one `(actor, operation, idempotency key)`.
    fn idempotency_rows(&self, actor_key: &str, operation: &str, idempotency_key: &str) -> i64 {
        let connection = Connection::open(&self.db_path).expect("open database");
        connection
            .query_row(
                r#"
                SELECT COUNT(*) FROM mutation_idempotency
                WHERE actor_key = ?1 AND operation = ?2 AND idempotency_key = ?3
                "#,
                [actor_key, operation, idempotency_key],
                |row| row.get(0),
            )
            .expect("count idempotency rows")
    }

    /// Settles one subtask directly, standing in for a finished work lane.
    fn settle_subtask(&self, subtask_id: &str) {
        let connection = Connection::open(&self.db_path).expect("open database");
        connection
            .execute(
                "UPDATE subtasks SET state = 'completed' WHERE subtask_id = ?1",
                [subtask_id],
            )
            .expect("settle subtask");
    }
}

#[test]
fn typed_tracking_fields_survive_submit_and_render_in_status_and_list() {
    let rig = Rig::new();
    let request = rig
        .request()
        .with_title(MetaTaskTitle::parse("typed intake".to_owned()).expect("valid title"))
        .with_urgency(MetaTaskUrgency::High)
        .with_due_on(DueDate::parse("2026-12-01".to_owned()).expect("valid due date"));
    let meta_task_id = rig.submit_id(request);

    let status = rig.status(&meta_task_id);
    let meta_task = status.meta_task();
    assert_eq!(
        meta_task.title.as_ref().map(MetaTaskTitle::as_str),
        Some("typed intake")
    );
    assert_eq!(meta_task.urgency, Some(MetaTaskUrgency::High));
    assert_eq!(
        meta_task.due_on.as_ref().map(DueDate::as_str),
        Some("2026-12-01")
    );
    assert_eq!(meta_task.closure, None);
    assert!(status.supersedes().is_empty());
    assert_eq!(status.superseded_by(), None);
    assert_eq!(status.annotations().verdict, None);
    assert_eq!(status.annotations().acked, None);

    let handle = meta_task
        .handle
        .expect("a migrated row always has a handle");
    assert!(handle.get() >= 1);

    let page = rig.list(MetaTaskListQuery::new(10, 0));
    assert_eq!(page.len(), 1);
    let row = &page[0];
    assert_eq!(row.meta_task_id().as_str(), meta_task_id);
    assert_eq!(row.title().map(MetaTaskTitle::as_str), Some("typed intake"));
    assert_eq!(row.urgency(), Some(MetaTaskUrgency::High));
    assert_eq!(row.due_on().map(DueDate::as_str), Some("2026-12-01"));
    assert_eq!(row.closure(), None);
    assert_eq!(row.handle(), &handle);
    assert_eq!(row.dedupe_key(), None);
    assert_eq!(row.subtask_total(), 0);
    assert_eq!(row.subtask_open(), 0);
}

#[test]
fn submit_meta_task_still_returns_the_bare_id() {
    let rig = Rig::new();
    let meta_task_id = rig
        .covey
        .submit_meta_task(rig.request())
        .expect("submit meta task");
    assert_eq!(
        rig.status(&meta_task_id).meta_task().state(),
        MetaTaskState::Planning
    );
}

#[test]
fn dedupe_hit_returns_the_same_id_and_writes_nothing() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-42".to_owned()).expect("valid dedupe key");
    let first = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    assert!(!first.deduplicated);
    assert_eq!(first.state, MetaTaskState::Planning);
    let tasks_after_first = rig.table_count("meta_tasks");

    let hit_key = id_key("submit-meta");
    let hit_request = || {
        SubmitMetaTaskReq::try_from_raw_parts(
            rig.orchestrator.clone(),
            "typed meta task",
            hit_key.clone(),
        )
        .expect("valid submit-meta-task request")
        .with_dedupe_key(dedupe_key.clone())
    };
    let hit = rig.submit(hit_request());
    assert!(hit.deduplicated);
    assert_eq!(hit.state, MetaTaskState::Planning);
    assert_eq!(hit.meta_task_id, first.meta_task_id);
    assert!(hit.subtasks.is_empty(), "a dedupe hit files no subtasks");
    assert_eq!(rig.table_count("meta_tasks"), tasks_after_first);
    assert_eq!(
        rig.idempotency_rows(&rig.orchestrator, "submit_meta_task", &hit_key),
        1,
        "a dedupe hit records its response under the request's idempotency key"
    );
    assert_eq!(rig.table_count("meta_task_dedupe_keys"), 1);
    assert_eq!(
        rig.events_of(&first.meta_task_id, EventType::MetaTaskSubmitted)
            .len(),
        1,
        "a dedupe hit appends no second submission event"
    );

    let replayed = rig.submit(hit_request());
    assert_eq!(replayed, hit, "a retry of the hit's key replays the hit");
    assert_eq!(rig.table_count("meta_tasks"), tasks_after_first);
    assert_eq!(
        rig.idempotency_rows(&rig.orchestrator, "submit_meta_task", &hit_key),
        1,
        "a replay writes no second idempotency row"
    );
    assert_eq!(
        rig.events_of(&first.meta_task_id, EventType::MetaTaskSubmitted)
            .len(),
        1,
        "a replayed hit appends no second submission event"
    );
}

#[test]
fn the_same_dedupe_key_from_another_principal_creates_a_new_task() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-7".to_owned()).expect("valid dedupe key");
    let first = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    let other = register(&rig.covey, "other", SessionRole::Orchestrator);
    let second = rig.submit(
        SubmitMetaTaskReq::try_from_raw_parts(other, "typed meta task", id_key("submit-meta"))
            .expect("valid submit request")
            .with_dedupe_key(dedupe_key),
    );

    assert!(!second.deduplicated);
    assert_ne!(second.meta_task_id, first.meta_task_id);
    assert_eq!(rig.table_count("meta_tasks"), 2);
}

#[rstest]
#[case::cancelled(false)]
#[case::completed(true)]
fn a_task_that_ended_keeps_its_dedupe_key_and_never_matches_again(#[case] complete: bool) {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-21".to_owned()).expect("valid dedupe key");
    let first = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    if complete {
        rig.covey
            .complete_meta_task(rig.complete_request(&first.meta_task_id))
            .expect("complete the first task");
    } else {
        rig.covey
            .cancel_meta_task(rig.cancel_request(&first.meta_task_id))
            .expect("cancel the first task");
    }

    rig.clock.advance(1);
    let second = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    assert!(
        !second.deduplicated,
        "a task that ended must not resolve the key"
    );
    assert_ne!(second.meta_task_id, first.meta_task_id);
    assert_eq!(second.state, MetaTaskState::Planning);
    assert_eq!(
        rig.table_count("meta_task_dedupe_keys"),
        2,
        "the task that ended keeps its key row"
    );

    let third = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    assert!(third.deduplicated, "the open task resolves the key");
    assert_eq!(third.meta_task_id, second.meta_task_id);

    // The key lists every task filed under it, each under its own key.
    let page = rig.list(MetaTaskListQuery::new(10, 0).with_dedupe_key(dedupe_key));
    assert_eq!(
        ids(&page),
        [second.meta_task_id.clone(), first.meta_task_id.clone()]
    );
    for row in &page {
        assert_eq!(
            row.dedupe_key().map(MetaTaskDedupeKey::as_str),
            Some("intake-21")
        );
    }
}

#[test]
fn a_dedupe_hit_reports_the_state_of_the_task_it_returns() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-22".to_owned()).expect("valid dedupe key");
    let first = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    rig.create_subtask(&first.meta_task_id);

    let hit = rig.submit(rig.request().with_dedupe_key(dedupe_key));
    assert!(hit.deduplicated);
    assert_eq!(hit.meta_task_id, first.meta_task_id);
    assert_eq!(hit.state, MetaTaskState::Active);
}

#[test]
fn several_open_tasks_under_one_key_resolve_to_the_newest() {
    let rig = Rig::new();
    let older = rig.submit_id(rig.request());
    rig.clock.advance(1);
    let newer = rig.submit_id(rig.request());
    // The API never files two open tasks under one key, so both rows are
    // written straight to SQL, as a task that reopened would leave them.
    {
        let connection = Connection::open(&rig.db_path).expect("open database");
        let principal: String = connection
            .query_row(
                "SELECT agent_principal_id FROM sessions WHERE session_token = ?1",
                [rig.orchestrator.as_str()],
                |row| row.get(0),
            )
            .expect("read the submitting principal");
        for meta_task_id in [&older, &newer] {
            connection
                .execute(
                    "INSERT INTO meta_task_dedupe_keys (agent_principal_id, dedupe_key,
                         meta_task_id, created_at)
                     VALUES (?1, 'intake-23', ?2, ?3)",
                    rusqlite::params![principal, meta_task_id, NOW_MS],
                )
                .expect("file a task under the key");
        }
    }

    let dedupe_key = MetaTaskDedupeKey::parse("intake-23".to_owned()).expect("valid dedupe key");
    let hit = rig.submit(rig.request().with_dedupe_key(dedupe_key));
    assert!(hit.deduplicated);
    assert_eq!(hit.meta_task_id, newer);
}

#[test]
fn superseding_the_keyed_task_files_a_replacement_instead_of_a_hit() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-51".to_owned()).expect("valid dedupe key");
    let first = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    let tasks_after_first = rig.table_count("meta_tasks");

    let replacement = rig.submit(
        SubmitMetaTaskReq::try_from_raw_parts(
            rig.orchestrator.clone(),
            "replacement intake",
            id_key("submit-meta"),
        )
        .expect("valid submit-meta-task request")
        .with_dedupe_key(dedupe_key)
        .with_supersedes([parsed_id(&first.meta_task_id)]),
    );

    assert!(
        !replacement.deduplicated,
        "naming the keyed task in supersedes replaces it instead of hitting"
    );
    assert_ne!(replacement.meta_task_id, first.meta_task_id);
    assert_eq!(rig.table_count("meta_tasks"), tasks_after_first + 1);
    assert_eq!(
        rig.table_count("meta_task_dedupe_keys"),
        2,
        "the replacement files under the same key"
    );

    let replaced_status = rig.status(&first.meta_task_id);
    assert_eq!(
        replaced_status.meta_task().state(),
        MetaTaskState::Cancelled
    );
    assert_eq!(
        replaced_status.meta_task().closure,
        Some(MetaTaskClosure::Superseded)
    );
    assert_eq!(
        replaced_status.superseded_by().map(MetaTaskId::as_str),
        Some(replacement.meta_task_id.as_str())
    );
    assert_eq!(
        rig.cancelled_event_closure(&first.meta_task_id),
        Some(MetaTaskClosure::Superseded)
    );
    assert_eq!(
        rig.status(&replacement.meta_task_id).supersedes(),
        [parsed_id(&first.meta_task_id)]
    );
    assert_eq!(rig.table_count("meta_task_supersedes"), 1);
}

#[test]
fn dedupe_hit_replay_reports_the_task_state_now() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-58".to_owned()).expect("valid dedupe key");
    let first = rig.submit(rig.request().with_dedupe_key(dedupe_key.clone()));
    let tasks_after_first = rig.table_count("meta_tasks");

    let hit_key = id_key("submit-meta");
    let hit_request = || {
        SubmitMetaTaskReq::try_from_raw_parts(
            rig.orchestrator.clone(),
            "typed meta task",
            hit_key.clone(),
        )
        .expect("valid submit-meta-task request")
        .with_dedupe_key(dedupe_key.clone())
    };
    let hit = rig.submit(hit_request());
    assert!(hit.deduplicated);
    assert_eq!(hit.state, MetaTaskState::Planning);

    // Filing a subtask moves the task out of planning, so the state the hit
    // recorded is stale by the time the same key is retried.
    rig.create_subtask(&first.meta_task_id);
    assert_eq!(
        rig.status(&first.meta_task_id).meta_task().state(),
        MetaTaskState::Active
    );

    let replayed = rig.submit(hit_request());
    assert!(replayed.deduplicated);
    assert_eq!(replayed.meta_task_id, first.meta_task_id);
    assert_eq!(
        replayed.state,
        MetaTaskState::Active,
        "a replay reports the state the task reads now, not the one the hit froze"
    );
    assert!(replayed.subtasks.is_empty());
    assert_eq!(rig.table_count("meta_tasks"), tasks_after_first);
    assert_eq!(rig.table_count("meta_task_dedupe_keys"), 1);
    assert_eq!(
        rig.idempotency_rows(&rig.orchestrator, "submit_meta_task", &hit_key),
        1
    );
    assert_eq!(
        rig.events_of(&first.meta_task_id, EventType::MetaTaskSubmitted)
            .len(),
        1,
        "a replayed hit files nothing and appends no event"
    );
}

fn subtask_titles(titles: &[&str]) -> Vec<SubtaskTitle> {
    titles
        .iter()
        .map(|title| SubtaskTitle::parse((*title).to_owned()).expect("valid subtask title"))
        .collect()
}

/// Title, completion policy, routing key, evidence policy, and priority of
/// every subtask of a meta task, in filing order.
fn filed_subtasks(rig: &Rig, meta_task_id: &str) -> Vec<(String, String, String, String, i64)> {
    Connection::open(&rig.db_path)
        .expect("open database")
        .prepare(
            "SELECT title, completion_policy, routing_key, evidence_policy, priority
             FROM subtasks WHERE meta_task_id = ?1 ORDER BY rowid",
        )
        .expect("prepare subtask query")
        .query_map([meta_task_id], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .expect("query subtasks")
        .collect::<Result<Vec<_>, _>>()
        .expect("read subtasks")
}

#[test]
fn submit_with_subtask_titles_files_the_task_and_its_work_in_one_mutation() {
    let rig = Rig::new();
    let events = rig
        .covey
        .fetch_events(0, 1_000)
        .expect("fetch events")
        .len();
    let idempotency_rows = rig.table_count("mutation_idempotency");
    let request = rig
        .request()
        .with_subtask_titles(subtask_titles(&["gather", "write up"]));

    let submission = rig.submit(request.clone());

    assert!(!submission.deduplicated);
    assert_eq!(submission.state, MetaTaskState::Active);
    assert_eq!(
        submission
            .subtasks
            .iter()
            .map(|subtask| subtask.title.as_str())
            .collect::<Vec<_>>(),
        ["gather", "write up"]
    );
    let appended: Vec<EventType> = rig
        .covey
        .fetch_events(0, 1_000)
        .expect("fetch events")
        .iter()
        .skip(events)
        .map(Event::event_type)
        .collect();
    assert_eq!(
        appended,
        [
            EventType::MetaTaskSubmitted,
            EventType::WorkSubtaskCreated,
            EventType::WorkSubtaskCreated
        ]
    );
    assert_eq!(
        rig.table_count("mutation_idempotency"),
        idempotency_rows + 1,
        "the task and its subtasks share one idempotency row"
    );

    let replayed = rig.submit(request);
    assert_eq!(
        replayed, submission,
        "a replay answers the first submission"
    );
    assert_eq!(rig.table_count("subtasks"), 2, "a replay files nothing");

    // A subtask filed at submission is the subtask `create_subtask` files
    // under the opened workflow profile.
    rig.covey
        .create_subtask(
            CreateSubtaskRequest::try_from_raw_parts(
                rig.orchestrator.clone(),
                submission.meta_task_id.clone(),
                None,
                "reference",
                100,
                id_key("create-subtask"),
            )
            .expect("valid create-subtask request"),
        )
        .expect("create the reference subtask");
    let filed = filed_subtasks(&rig, &submission.meta_task_id);
    let (_, completion_policy, routing_key, evidence_policy, priority) = &filed[2];
    for (title, row) in ["gather", "write up"].into_iter().zip(&filed) {
        assert_eq!(
            row,
            &(
                title.to_owned(),
                completion_policy.clone(),
                routing_key.clone(),
                evidence_policy.clone(),
                *priority
            )
        );
    }
}

#[test]
fn a_dedupe_hit_files_no_subtasks_and_reports_none() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-24".to_owned()).expect("valid dedupe key");
    let keyed = || {
        rig.request()
            .with_dedupe_key(dedupe_key.clone())
            .with_subtask_titles(subtask_titles(&["only once"]))
    };
    let first = rig.submit(keyed());
    assert_eq!(first.subtasks.len(), 1);

    let hit = rig.submit(keyed());

    assert!(hit.deduplicated);
    assert_eq!(hit.meta_task_id, first.meta_task_id);
    assert!(
        hit.subtasks.is_empty(),
        "a dedupe hit reports no filed subtasks"
    );
    assert_eq!(rig.table_count("subtasks"), 1, "a dedupe hit files nothing");
}

#[test]
fn update_sets_and_clears_tracking_fields_and_records_one_event() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(
        rig.request()
            .with_title(MetaTaskTitle::parse("first title".to_owned()).expect("valid title"))
            .with_urgency(MetaTaskUrgency::Low)
            .with_due_on(DueDate::parse("2026-12-01".to_owned()).expect("valid due date")),
    );
    let submitted_at = rig.status(&meta_task_id).meta_task().updated_at().get();

    rig.clock.advance(5);
    let request = rig
        .update_request(&meta_task_id)
        .with_title(FieldChange::Set(
            MetaTaskTitle::parse("second title".to_owned()).expect("valid title"),
        ))
        .with_urgency(FieldChange::Clear);
    let row = rig
        .covey
        .update_meta_task(request.clone())
        .expect("update the tracking fields");

    assert_eq!(row.meta_task_id().as_str(), meta_task_id);
    assert_eq!(row.title().map(MetaTaskTitle::as_str), Some("second title"));
    assert_eq!(row.urgency(), None);
    assert_eq!(
        row.due_on().map(DueDate::as_str),
        Some("2026-12-01"),
        "a field the request does not name keeps its value"
    );
    assert_eq!(row.state(), MetaTaskState::Planning);
    assert!(row.updated_at().get() > submitted_at);

    let events = rig.events_of(&meta_task_id, EventType::MetaTaskUpdated);
    assert_eq!(events.len(), 1);
    match events[0].typed().expect("typed update payload").payload {
        EventPayload::MetaTaskUpdated(recorded) => assert_eq!(recorded, request),
        other => panic!("unexpected update payload: {other:?}"),
    }
    assert_eq!(
        rig.list(MetaTaskListQuery::new(10, 0)),
        [row],
        "the update answers the row a list page returns"
    );
}

#[rstest]
#[case::completed(true)]
#[case::cancelled(false)]
fn update_is_allowed_on_a_task_that_ended(#[case] complete: bool) {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    if complete {
        rig.covey
            .complete_meta_task(rig.complete_request(&meta_task_id))
            .expect("complete the task");
    } else {
        rig.covey
            .cancel_meta_task(rig.cancel_request(&meta_task_id))
            .expect("cancel the task");
    }
    let before = rig.status(&meta_task_id);

    let row = rig
        .covey
        .update_meta_task(
            rig.update_request(&meta_task_id)
                .with_due_on(FieldChange::Set(
                    DueDate::parse("2027-01-15".to_owned()).expect("valid due date"),
                )),
        )
        .expect("update a task that ended");

    assert_eq!(row.due_on().map(DueDate::as_str), Some("2027-01-15"));
    assert_eq!(row.state(), before.meta_task().state());
    assert_eq!(row.closure(), before.meta_task().closure);
}

#[test]
fn update_without_a_change_is_refused_and_writes_nothing() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());

    let error = rig
        .covey
        .update_meta_task(rig.update_request(&meta_task_id))
        .expect_err("an update must change a field");
    assert!(
        matches!(error, CoveyError::TypeValidationError(_)),
        "unexpected error: {error:?}"
    );
    assert!(
        rig.events_of(&meta_task_id, EventType::MetaTaskUpdated)
            .is_empty()
    );
}

#[test]
fn update_requires_an_orchestrator_session_and_a_known_task() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    let executor = register(&rig.covey, "executor", SessionRole::Executor);

    let refused = rig.covey.update_meta_task(
        UpdateMetaTaskReq::try_from_raw_parts(
            executor,
            meta_task_id.as_str(),
            id_key("update-meta"),
        )
        .expect("valid update request")
        .with_urgency(FieldChange::Set(MetaTaskUrgency::High)),
    );
    assert!(
        matches!(refused, Err(CoveyError::WrongRole { .. })),
        "unexpected result: {refused:?}"
    );

    let unknown = rig.covey.update_meta_task(
        rig.update_request("meta-missing")
            .with_urgency(FieldChange::Set(MetaTaskUrgency::High)),
    );
    assert!(
        matches!(unknown, Err(CoveyError::MetaTaskNotFound)),
        "unexpected result: {unknown:?}"
    );
    assert_eq!(rig.status(&meta_task_id).meta_task().urgency, None);
}

#[test]
fn a_replayed_update_key_appends_one_event() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    let request = rig
        .update_request(&meta_task_id)
        .with_urgency(FieldChange::Set(MetaTaskUrgency::High));

    let first = rig
        .covey
        .update_meta_task(request.clone())
        .expect("update the urgency");
    let replayed = rig
        .covey
        .update_meta_task(request)
        .expect("replay the same update");

    assert_eq!(replayed, first);
    assert_eq!(
        rig.events_of(&meta_task_id, EventType::MetaTaskUpdated)
            .len(),
        1
    );
}

#[test]
fn a_compact_page_omits_prompt_text_and_changes_nothing_else() {
    let rig = Rig::new();
    rig.submit_id(
        rig.request()
            .with_title(MetaTaskTitle::parse("titled".to_owned()).expect("valid title"))
            .with_urgency(MetaTaskUrgency::Low),
    );
    rig.clock.advance(1);
    rig.submit_id(rig.request());

    let full = rig.list(MetaTaskListQuery::new(10, 0));
    let compact = rig.list(MetaTaskListQuery::new(10, 0).with_compact(true));
    assert_eq!(full.len(), 2);
    assert_eq!(ids(&compact), ids(&full));
    for (full_row, compact_row) in full.iter().zip(&compact) {
        assert_eq!(
            full_row.prompt_text().map(|prompt| prompt.as_str()),
            Some("typed meta task")
        );
        assert_eq!(compact_row.prompt_text(), None);
        let mut expected = serde_json::to_value(full_row).expect("serialize the full row");
        expected
            .as_object_mut()
            .expect("a row is a JSON object")
            .remove("prompt_text")
            .expect("the full row carries prompt_text");
        assert_eq!(
            serde_json::to_value(compact_row).expect("serialize the compact row"),
            expected
        );
    }
}

#[test]
fn supersede_retires_an_open_task_with_the_superseded_closure() {
    let rig = Rig::new();
    let replaced = rig.submit_id(rig.request());
    let replacement = rig.submit_id(rig.request().with_supersedes([parsed_id(&replaced)]));

    let status = rig.status(&replaced);
    assert_eq!(status.meta_task().state(), MetaTaskState::Cancelled);
    assert_eq!(
        status.meta_task().closure,
        Some(MetaTaskClosure::Superseded)
    );
    assert_eq!(
        status.superseded_by().map(MetaTaskId::as_str),
        Some(replacement.as_str())
    );
    assert_eq!(
        rig.cancelled_event_closure(&replaced),
        Some(MetaTaskClosure::Superseded)
    );

    let replacement_status = rig.status(&replacement);
    assert_eq!(replacement_status.supersedes(), [parsed_id(&replaced)]);
    assert_eq!(replacement_status.superseded_by(), None);
    assert_eq!(rig.table_count("meta_task_supersedes"), 1);
}

#[test]
fn supersede_of_a_terminal_task_keeps_its_state_and_closure() {
    let rig = Rig::new();
    let replaced = rig.submit_id(rig.request());
    rig.covey
        .complete_meta_task(rig.complete_request(&replaced))
        .expect("complete the task to replace");
    let replacement = rig.submit_id(rig.request().with_supersedes([parsed_id(&replaced)]));

    let status = rig.status(&replaced);
    assert_eq!(status.meta_task().state(), MetaTaskState::Completed);
    assert_eq!(status.meta_task().closure, Some(MetaTaskClosure::Done));
    assert_eq!(
        status.superseded_by().map(MetaTaskId::as_str),
        Some(replacement.as_str())
    );
    assert!(
        rig.events_of(&replaced, EventType::MetaTaskCancelled)
            .is_empty(),
        "a finished task is not retired again"
    );
    assert_eq!(rig.table_count("meta_task_supersedes"), 1);
}

#[test]
fn superseding_a_replaced_task_is_refused_and_creates_nothing() {
    let rig = Rig::new();
    let replaced = rig.submit_id(rig.request());
    let replacement = rig.submit_id(rig.request().with_supersedes([parsed_id(&replaced)]));
    let tasks_before = rig.table_count("meta_tasks");

    let error = rig
        .covey
        .submit_meta_task_reporting(rig.request().with_supersedes([parsed_id(&replaced)]))
        .expect_err("a replaced task cannot be replaced twice");
    match error {
        CoveyError::MetaTaskAlreadySuperseded {
            meta_task_id: reported,
            superseded_by,
        } => {
            assert_eq!(reported, replaced);
            assert_eq!(superseded_by, replacement);
        }
        other => panic!("unexpected error: {other}"),
    }
    assert_eq!(rig.table_count("meta_tasks"), tasks_before);
    assert_eq!(rig.table_count("meta_task_supersedes"), 1);
    assert_eq!(
        rig.status(&replaced).meta_task().closure,
        Some(MetaTaskClosure::Superseded)
    );
}

#[test]
fn superseding_an_unknown_task_is_refused_and_creates_nothing() {
    let rig = Rig::new();
    let tasks_before = rig.table_count("meta_tasks");

    let error = rig
        .covey
        .submit_meta_task_reporting(rig.request().with_supersedes([parsed_id("meta_unknown")]))
        .expect_err("an unknown replaced task is refused");
    assert!(matches!(error, CoveyError::MetaTaskNotFound), "{error:?}");
    assert_eq!(rig.table_count("meta_tasks"), tasks_before);
    assert_eq!(rig.table_count("meta_task_supersedes"), 0);
}

#[test]
fn duplicate_supersede_ids_are_folded_and_order_kept() {
    let rig = Rig::new();
    let first = rig.submit_id(rig.request());
    rig.clock.advance(1_000);
    let second = rig.submit_id(rig.request());
    let mut request = rig.request();
    request.supersedes = vec![parsed_id(&second), parsed_id(&first), parsed_id(&second)];
    let replacement = rig.submit_id(request);

    assert_eq!(
        rig.status(&replacement).supersedes(),
        [parsed_id(&second), parsed_id(&first)],
        "duplicates fold away and the named order survives"
    );
    assert_eq!(rig.table_count("meta_task_supersedes"), 2);
    assert_eq!(
        rig.status(&first).meta_task().state(),
        MetaTaskState::Cancelled
    );
    assert_eq!(
        rig.status(&second).meta_task().state(),
        MetaTaskState::Cancelled
    );
}

#[test]
fn cancel_stores_the_dropped_default_and_carries_it_in_the_event() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.covey
        .cancel_meta_task(rig.cancel_request(&meta_task_id))
        .expect("cancel the meta task");

    let status = rig.status(&meta_task_id);
    assert_eq!(status.meta_task().state(), MetaTaskState::Cancelled);
    assert_eq!(status.meta_task().closure, Some(MetaTaskClosure::Dropped));
    assert_eq!(
        rig.cancelled_event_closure(&meta_task_id),
        Some(MetaTaskClosure::Dropped)
    );
}

#[test]
fn cancel_stores_an_explicit_closure_and_carries_it_in_the_event() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.covey
        .cancel_meta_task(
            rig.cancel_request(&meta_task_id)
                .with_closure(MetaTaskClosure::UpstreamClosed),
        )
        .expect("cancel the meta task");

    let status = rig.status(&meta_task_id);
    assert_eq!(
        status.meta_task().closure,
        Some(MetaTaskClosure::UpstreamClosed)
    );
    assert_eq!(
        rig.cancelled_event_closure(&meta_task_id),
        Some(MetaTaskClosure::UpstreamClosed)
    );
}

#[test]
fn complete_a_childless_planning_task_stores_done_and_one_event() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.covey
        .complete_meta_task(rig.complete_request(&meta_task_id))
        .expect("complete the meta task");

    let status = rig.status(&meta_task_id);
    assert_eq!(status.meta_task().state(), MetaTaskState::Completed);
    assert_eq!(status.meta_task().closure, Some(MetaTaskClosure::Done));
    assert_eq!(
        rig.events_of(&meta_task_id, EventType::MetaTaskCompleted)
            .len(),
        1
    );
    assert!(
        rig.events_of(&meta_task_id, EventType::MetaTaskCancelled)
            .is_empty(),
        "completing tears nothing down"
    );
}

#[test]
fn complete_refuses_an_already_finished_task() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.covey
        .complete_meta_task(rig.complete_request(&meta_task_id))
        .expect("complete the childless task");

    let error = rig
        .covey
        .complete_meta_task(
            rig.complete_request(&meta_task_id)
                .with_closure(MetaTaskClosure::UpstreamClosed),
        )
        .expect_err("a finished task cannot complete a second time");
    assert!(matches!(error, CoveyError::IllegalTransition { .. }));

    let status = rig.status(&meta_task_id);
    assert_eq!(status.meta_task().state(), MetaTaskState::Completed);
    assert_eq!(
        status.meta_task().closure,
        Some(MetaTaskClosure::Done),
        "the refused completion leaves the stored closure alone"
    );
    assert_eq!(
        rig.events_of(&meta_task_id, EventType::MetaTaskCompleted)
            .len(),
        1,
        "the refused completion appends no second event"
    );
}

#[test]
fn complete_refuses_a_task_with_an_open_subtask() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.create_subtask(&meta_task_id);

    let error = rig
        .covey
        .complete_meta_task(rig.complete_request(&meta_task_id))
        .expect_err("a task with open subtasks cannot be completed");
    match error {
        CoveyError::MetaTaskHasOpenSubtasks {
            meta_task_id: reported,
            open_subtasks,
        } => {
            assert_eq!(reported, meta_task_id);
            assert_eq!(open_subtasks, 1);
        }
        other => panic!("unexpected error: {other}"),
    }

    let status = rig.status(&meta_task_id);
    assert_eq!(status.meta_task().state(), MetaTaskState::Active);
    assert_eq!(status.meta_task().closure, None);
}

#[test]
fn complete_refuses_a_cancelled_task() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.covey
        .cancel_meta_task(rig.cancel_request(&meta_task_id))
        .expect("cancel the meta task");

    let error = rig
        .covey
        .complete_meta_task(rig.complete_request(&meta_task_id))
        .expect_err("a cancelled task cannot be completed");
    assert!(matches!(error, CoveyError::IllegalTransition { .. }));
    assert_eq!(
        rig.status(&meta_task_id).meta_task().closure,
        Some(MetaTaskClosure::Dropped)
    );
}

#[test]
fn replayed_complete_key_appends_one_event() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    let key = id_key("complete-meta");
    let request = || {
        CompleteMetaTaskReq::try_from_raw_parts(
            rig.orchestrator.clone(),
            meta_task_id.clone(),
            key.clone(),
        )
        .expect("valid complete request")
    };

    rig.covey
        .complete_meta_task(request())
        .expect("first completion");
    rig.covey
        .complete_meta_task(request())
        .expect("the same key replays the first completion");

    assert_eq!(
        rig.events_of(&meta_task_id, EventType::MetaTaskCompleted)
            .len(),
        1
    );
}

#[test]
fn annotate_sets_every_key_then_clears_and_records_one_event_per_call() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());

    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Set(
            MetaTaskAnnotationValue::verdict("looks right".to_owned()).expect("valid verdict"),
        ),
    )
    .expect("annotate verdict");
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Set(MetaTaskAnnotationValue::acked(true)),
    )
    .expect("annotate acked");
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Set(
            MetaTaskAnnotationValue::tier("core".to_owned()).expect("valid tier"),
        ),
    )
    .expect("annotate tier");
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Set(
            MetaTaskAnnotationValue::entity("intake".to_owned()).expect("valid entity"),
        ),
    )
    .expect("annotate entity");

    let annotations = rig.status(&meta_task_id).annotations().clone();
    assert_eq!(annotations.verdict.as_deref(), Some("looks right"));
    assert_eq!(annotations.acked, Some(true));
    assert_eq!(annotations.tier.as_deref(), Some("core"));
    assert_eq!(annotations.entity.as_deref(), Some("intake"));
    assert_eq!(rig.table_count("meta_task_annotations"), 4);

    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Clear(covey::MetaTaskAnnotationKey::Tier),
    )
    .expect("clear a set key");
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Clear(covey::MetaTaskAnnotationKey::Entity),
    )
    .expect("clear a set key");
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Clear(covey::MetaTaskAnnotationKey::Entity),
    )
    .expect("clearing an absent key succeeds");

    let annotations = rig.status(&meta_task_id).annotations().clone();
    assert_eq!(annotations.verdict.as_deref(), Some("looks right"));
    assert_eq!(annotations.acked, Some(true));
    assert_eq!(annotations.tier, None);
    assert_eq!(annotations.entity, None);
    assert_eq!(rig.table_count("meta_task_annotations"), 2);
    assert_eq!(
        rig.events_of(&meta_task_id, EventType::MetaTaskAnnotated)
            .len(),
        7,
        "each call appends exactly one annotation event"
    );
}

#[test]
fn annotate_requires_an_orchestrator_session() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    let executor = register(&rig.covey, "executor", SessionRole::Executor);

    let error = rig
        .covey
        .annotate_meta_task(
            AnnotateMetaTaskReq::try_from_raw_parts(
                executor,
                meta_task_id.clone(),
                MetaTaskAnnotationChange::Set(MetaTaskAnnotationValue::acked(true)),
                id_key("annotate-meta"),
            )
            .expect("valid annotate request"),
        )
        .expect_err("an executor may not annotate");
    assert!(matches!(error, CoveyError::WrongRole { .. }));
    assert_eq!(rig.table_count("meta_task_annotations"), 0);
}

#[test]
fn blank_annotation_values_are_type_validation_errors() {
    for refused in [
        MetaTaskAnnotationValue::verdict("  "),
        MetaTaskAnnotationValue::tier("".to_owned()),
        MetaTaskAnnotationValue::entity("\t".to_owned()),
    ] {
        let error: CoveyError = refused.expect_err("blank annotation text").into();
        assert!(matches!(error, CoveyError::TypeValidationError(_)));
    }
}

#[rstest]
#[case(MetaTaskListState::Planning, MetaTaskState::Planning)]
#[case(MetaTaskListState::Active, MetaTaskState::Active)]
#[case(MetaTaskListState::Completed, MetaTaskState::Completed)]
#[case(MetaTaskListState::Cancelled, MetaTaskState::Cancelled)]
fn list_state_filter_selects_exactly_one_state(
    #[case] filter: MetaTaskListState,
    #[case] expected: MetaTaskState,
) {
    let rig = Rig::new();
    let planning = rig.submit_id(rig.request());
    let active = rig.submit_id(rig.request());
    rig.create_subtask(&active);
    let completed = rig.submit_id(rig.request());
    rig.covey
        .complete_meta_task(rig.complete_request(&completed))
        .expect("complete a childless task");
    let cancelled = rig.submit_id(rig.request());
    rig.covey
        .cancel_meta_task(rig.cancel_request(&cancelled))
        .expect("cancel a task");

    let page = rig.list(MetaTaskListQuery::new(10, 0).with_state(filter));
    assert_eq!(page.len(), 1, "one task is in {filter}");
    let row = &page[0];
    assert_eq!(row.state(), expected);
    let expected_id: &str = match expected {
        MetaTaskState::Planning => planning.as_str(),
        MetaTaskState::Active => active.as_str(),
        MetaTaskState::Completed => completed.as_str(),
        MetaTaskState::Cancelled => cancelled.as_str(),
    };
    assert_eq!(row.meta_task_id().as_str(), expected_id);
}

#[test]
fn list_open_filter_returns_planning_and_active_tasks() {
    let rig = Rig::new();
    let planning = rig.submit_id(rig.request());
    let active = rig.submit_id(rig.request());
    rig.create_subtask(&active);
    let completed = rig.submit_id(rig.request());
    rig.covey
        .complete_meta_task(rig.complete_request(&completed))
        .expect("complete a childless task");

    let mut open =
        ids(&rig.list(MetaTaskListQuery::new(10, 0).with_state(MetaTaskListState::Open)));
    open.sort();
    let mut expected = vec![planning, active];
    expected.sort();
    assert_eq!(open, expected);
}

#[test]
fn list_due_before_excludes_rows_without_a_due_date() {
    let rig = Rig::new();
    let early = rig.submit_id(
        rig.request()
            .with_due_on(DueDate::parse("2026-01-01".to_owned()).expect("valid due date")),
    );
    let late = rig.submit_id(
        rig.request()
            .with_due_on(DueDate::parse("2026-06-01".to_owned()).expect("valid due date")),
    );
    let undated = rig.submit_id(rig.request());

    let page = rig.list(
        MetaTaskListQuery::new(10, 0)
            .with_due_before(DueDate::parse("2026-03-01".to_owned()).expect("valid due date")),
    );
    assert_eq!(ids(&page), [early]);
    let returned = ids(&page);
    assert!(!returned.contains(&late));
    assert!(!returned.contains(&undated));
}

#[test]
fn list_source_thread_filter_matches_the_linked_task() {
    let rig = Rig::new();
    let linked = rig.submit_id(rig.request().with_source_link(submitted_link(SOURCE_PATH)));
    let unlinked = rig.submit_id(rig.request());

    let page = rig.list(MetaTaskListQuery::new(10, 0).with_source_thread_id(THREAD_ID));
    assert_eq!(ids(&page), [linked]);
    assert!(!ids(&page).contains(&unlinked));
    assert_eq!(
        page[0]
            .source_link()
            .expect("the listed row carries its link")
            .thread_id(),
        THREAD_ID
    );
}

#[test]
fn list_dedupe_key_filter_matches_the_filed_key() {
    let rig = Rig::new();
    let dedupe_key = MetaTaskDedupeKey::parse("intake-9".to_owned()).expect("valid dedupe key");
    let keyed = rig.submit_id(rig.request().with_dedupe_key(dedupe_key.clone()));
    let plain = rig.submit_id(rig.request());

    let page = rig.list(MetaTaskListQuery::new(10, 0).with_dedupe_key(dedupe_key));
    assert_eq!(ids(&page), [keyed]);
    assert!(!ids(&page).contains(&plain));
    assert_eq!(
        page[0].dedupe_key().map(MetaTaskDedupeKey::as_str),
        Some("intake-9")
    );
}

#[test]
fn list_sorts_place_undated_and_unurged_rows_last() {
    let rig = Rig::new();
    let undated = rig.submit_id(rig.request());
    rig.clock.advance(1_000);
    let dated = rig.submit_id(
        rig.request()
            .with_due_on(DueDate::parse("2026-02-01".to_owned()).expect("valid due date")),
    );
    rig.clock.advance(1_000);
    let plain = rig.submit_id(rig.request());
    rig.clock.advance(1_000);
    let urgent = rig.submit_id(rig.request().with_urgency(MetaTaskUrgency::High));

    let by_creation =
        ids(&rig.list(MetaTaskListQuery::new(10, 0).with_sort(MetaTaskSort::CreatedAt)));
    assert_eq!(
        by_creation,
        [
            urgent.clone(),
            plain.clone(),
            dated.clone(),
            undated.clone()
        ]
    );

    let by_due = ids(&rig.list(MetaTaskListQuery::new(10, 0).with_sort(MetaTaskSort::Due)));
    assert_eq!(
        by_due,
        [
            dated.clone(),
            urgent.clone(),
            plain.clone(),
            undated.clone()
        ],
        "the dated row leads and the undated row trails"
    );

    let by_urgency = ids(&rig.list(MetaTaskListQuery::new(10, 0).with_sort(MetaTaskSort::Urgency)));
    assert_eq!(
        by_urgency,
        [urgent, plain, dated, undated],
        "the urgent row leads and rows without an urgency trail"
    );
}

#[rstest]
#[case(false)]
#[case(true)]
fn discovery_activity_tracks_children_without_rewriting_parent(#[case] compact: bool) {
    let rig = Rig::new();
    let active = rig.submit_id(rig.request());
    let empty = rig.submit_id(rig.request());
    let old = rig.submit_id(rig.request());
    let first = rig.create_subtask(&active);
    rig.create_subtask(&old);
    let parent_before = rig.status(&active).meta_task().updated_at();
    rig.clock.advance(8 * 86_400_000);
    let second = rig.create_subtask(&active);
    rig.clock.advance(1_000);
    let edited = rig
        .covey
        .update_subtask(
            covey::UpdateSubtaskReq::try_from_raw_parts(
                &rig.orchestrator,
                &first,
                id_key("edit-child"),
            )
            .expect("request")
            .with_title(SubtaskTitle::parse("Edited child").expect("title")),
        )
        .expect("edit child");

    let page = rig.list(MetaTaskListQuery::new(10, 0).with_compact(compact));
    let row = page
        .iter()
        .find(|row| row.meta_task_id().as_str() == active)
        .expect("active row");
    assert_eq!(row.updated_at(), edited.updated_at());
    assert_eq!(rig.status(&active).meta_task().updated_at(), parent_before);
    for id in [&empty, &old] {
        let row = page
            .iter()
            .find(|row| row.meta_task_id().as_str() == id)
            .expect("control row");
        assert_eq!(row.updated_at().get(), NOW_MS);
    }
    assert!(
        rig.covey
            .subtask_status(&second)
            .expect("second")
            .subtask()
            .updated_at()
            < row.updated_at()
    );

    rig.clock.advance(1_000);
    let updated_parent = rig
        .covey
        .update_meta_task(rig.update_request(&active).with_title(FieldChange::Set(
            MetaTaskTitle::parse("Parent edited later").expect("title"),
        )))
        .expect("edit parent");
    assert_eq!(
        updated_parent.updated_at().get(),
        NOW_MS + 8 * 86_400_000 + 2_000
    );
    assert_eq!(
        updated_parent.updated_at(),
        rig.status(&active).meta_task().updated_at()
    );
}

#[test]
fn list_counts_total_and_open_subtasks() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    let first = rig.create_subtask(&meta_task_id);
    rig.create_subtask(&meta_task_id);
    rig.settle_subtask(&first);

    let page = rig.list(MetaTaskListQuery::new(10, 0));
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].subtask_total(), 2);
    assert_eq!(page[0].subtask_open(), 1);
}

#[test]
fn list_rows_carry_annotations() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Set(MetaTaskAnnotationValue::acked(false)),
    )
    .expect("annotate acked");
    rig.annotate(
        &meta_task_id,
        MetaTaskAnnotationChange::Set(
            MetaTaskAnnotationValue::verdict("accepted".to_owned()).expect("valid verdict"),
        ),
    )
    .expect("annotate verdict");

    let page = rig.list(MetaTaskListQuery::new(10, 0));
    let annotations = page[0].annotations();
    assert_eq!(annotations.acked, Some(false));
    assert_eq!(annotations.verdict.as_deref(), Some("accepted"));
    assert_eq!(annotations.tier, None);
}

#[test]
fn handle_resolves_the_meta_task_and_unknown_handles_are_refused() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    let handle = rig
        .status(&meta_task_id)
        .meta_task()
        .handle
        .expect("a migrated row always has a handle");

    assert_eq!(
        rig.covey
            .meta_task_id_for_handle(handle)
            .expect("resolve a known handle")
            .as_str(),
        meta_task_id
    );
    assert_eq!(
        handle,
        MetaTaskHandle::parse(handle.to_string()).expect("handle text round-trips")
    );

    let unknown = MetaTaskHandle::parse("9999").expect("valid handle");
    let error = rig
        .covey
        .meta_task_id_for_handle(unknown)
        .expect_err("an unknown handle is refused");
    assert!(
        matches!(error, CoveyError::MetaTaskHandleNotFound { handle: 9999 }),
        "{error:?}"
    );
}

#[test]
fn a_completed_childless_task_takes_no_new_subtask_and_stays_closed() {
    let rig = Rig::new();
    let meta_task_id = rig.submit_id(rig.request());
    rig.covey
        .complete_meta_task(rig.complete_request(&meta_task_id))
        .expect("complete a childless task");

    let error = rig
        .covey
        .create_work_subtask(rig.work_request(&meta_task_id))
        .expect_err("a finished task takes no new work");

    assert!(
        matches!(error, CoveyError::MetaTaskUnavailable { .. }),
        "unexpected error: {error}"
    );
    let status = rig.status(&meta_task_id);
    assert_eq!(
        status.meta_task().state(),
        MetaTaskState::Completed,
        "an explicit completion is durable"
    );
    assert_eq!(status.meta_task().closure, Some(MetaTaskClosure::Done));
    assert!(
        status.subtasks().is_empty(),
        "the refused request writes no subtask"
    );
}

#[test]
fn list_filters_by_tier_and_exclude_tier_while_preserving_untiered_rows() {
    let rig = Rig::new();
    let untiered = rig.submit_id(rig.request());
    let scratch = rig.submit_id(rig.request());
    let inbox = rig.submit_id(rig.request());

    rig.covey
        .annotate_meta_task(
            AnnotateMetaTaskReq::try_from_raw_parts(
                rig.orchestrator.clone(),
                scratch.clone(),
                MetaTaskAnnotationChange::Set(
                    MetaTaskAnnotationValue::tier("pi-scratch").expect("valid tier"),
                ),
                id_key("annotate-scratch"),
            )
            .expect("valid request"),
        )
        .expect("annotate scratch");
    rig.covey
        .annotate_meta_task(
            AnnotateMetaTaskReq::try_from_raw_parts(
                rig.orchestrator.clone(),
                inbox.clone(),
                MetaTaskAnnotationChange::Set(
                    MetaTaskAnnotationValue::tier("inbox").expect("valid tier"),
                ),
                id_key("annotate-inbox"),
            )
            .expect("valid request"),
        )
        .expect("annotate inbox");

    let only_scratch = rig.list(MetaTaskListQuery::new(50, 0).with_tier("pi-scratch"));
    assert_eq!(
        only_scratch
            .iter()
            .map(|row| row.meta_task_id().as_str())
            .collect::<Vec<_>>(),
        vec![scratch.as_str()]
    );

    let without_scratch = rig.list(MetaTaskListQuery::new(50, 0).with_exclude_tier("pi-scratch"));
    let ids: Vec<&str> = without_scratch
        .iter()
        .map(|row| row.meta_task_id().as_str())
        .collect();
    assert!(ids.contains(&untiered.as_str()), "untiered rows remain");
    assert!(ids.contains(&inbox.as_str()), "other tiers remain");
    assert!(!ids.contains(&scratch.as_str()), "excluded tier is omitted");

    let contradictory = rig.list(
        MetaTaskListQuery::new(50, 0)
            .with_tier("pi-scratch")
            .with_exclude_tier("pi-scratch"),
    );
    assert!(contradictory.is_empty());
}
