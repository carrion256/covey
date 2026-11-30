//! Upgrading a pre-042 database repairs claims leaked into detached subtasks,
//! refuses every later write that would recreate the leak, keeps operator
//! blocker resolution metadata coherent, and adds the age-scan indexes.
//!
//! A pre-042 store is built by applying migrations 001 through 041 and then
//! writing rows straight to SQL: the shape a store written before the
//! invariant was stated holds. Opening that file through `Covey` applies 042.

use std::{fs, path::PathBuf, sync::Arc};

use covey::{ClaimState, Covey, ManualClock, OperatorBlockerState, SubtaskState};
use rusqlite::{Connection, params};
use rusqlite_migration::{M, Migrations};
use tempfile::TempDir;

/// Schema version a store reaches after migrations 001 through 041.
const PRE_SETTLEMENT_VERSION: usize = 41;
const NOW_MS: i64 = 1_700_000_000_000;
/// Beyond any wall clock a run observes, so the repair's `MAX(updated_at, now)`
/// keeps a row already dated this far ahead exactly as it was.
const FUTURE_MS: i64 = 9_000_000_000_000;

const DETACHED_CLAIM_GUARD: &str = "detached subtask state must not hold a claim";
const OPEN_BLOCKER_GUARD: &str = "open operator blocker must not carry resolution metadata";
const RESOLVED_BLOCKER_GUARD: &str = "resolved operator blocker must carry resolution metadata";
const BLOCKER_STATE_GUARD: &str = "operator blocker state must be open or resolved";

/// The six detached states migration 042 repairs and its trigger now guards.
const DETACHED_STATES: [&str; 6] = [
    "available",
    "applied",
    "completed",
    "failed",
    "abandoned",
    "decided",
];

/// The three states the repair must leave alone.
const CARRIED_STATES: [&str; 3] = ["claimed", "in_progress", "review_pending"];

/// Work subtask id, state, and completion policy seeded before 042. The review
/// subtask `sub-decided` is seeded separately because only review subtasks may
/// use the `decided` state.
const SEEDED_WORK: [(&str, &str, &str); 8] = [
    ("sub-available", "available", "direct"),
    ("sub-applied", "applied", "canonical_apply"),
    ("sub-completed", "completed", "direct"),
    ("sub-failed", "failed", "direct"),
    ("sub-abandoned", "abandoned", "direct"),
    ("sub-claimed", "claimed", "direct"),
    ("sub-in-progress", "in_progress", "direct"),
    ("sub-review-pending", "review_pending", "reviewed"),
];

const DECIDED_SUBTASK: &str = "sub-decided";

/// One operator blocker shape the resolution triggers must refuse.
type RefusedBlocker = (
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    Option<i64>,
);

struct TestDb {
    _dir: TempDir,
    path: PathBuf,
    connection: Connection,
}

/// Every migration source, in application order.
fn migration_sources() -> Vec<String> {
    let migrations_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/migrations");
    let mut paths = fs::read_dir(migrations_dir)
        .expect("read migrations")
        .map(|entry| entry.expect("migration entry").path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("sql"))
        .collect::<Vec<_>>();
    assert!(
        paths.len() > PRE_SETTLEMENT_VERSION,
        "expected more than {PRE_SETTLEMENT_VERSION} migration files, found {}",
        paths.len()
    );
    paths.sort();
    paths
        .into_iter()
        .map(|path| fs::read_to_string(path).expect("read migration SQL"))
        .collect()
}

/// A store with the migrations before 042 applied and nothing after them.
fn pre_042_database() -> TestDb {
    let dir = TempDir::new().expect("temporary database directory");
    let path = dir.path().join("covey.db");
    let mut connection = Connection::open(&path).expect("open database");
    let sources = migration_sources();
    let migrations = Migrations::new(
        sources
            .iter()
            .take(PRE_SETTLEMENT_VERSION)
            .map(|source| M::up(source.as_str()))
            .collect(),
    );
    connection
        .pragma_update(None, "foreign_keys", "OFF")
        .expect("disable foreign keys around migrations");
    let migration_result = migrations.to_latest(&mut connection);
    connection
        .pragma_update(None, "foreign_keys", "ON")
        .expect("restore foreign keys after migrations");
    migration_result.expect("apply migrations");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read pre-042 schema version");
    assert_eq!(version, PRE_SETTLEMENT_VERSION as i64);
    seed_pre_settlement_rows(&connection);
    TestDb {
        _dir: dir,
        path,
        connection,
    }
}

/// Opening through Covey applies the current migration suite to the old file.
fn upgrade(db: &TestDb) -> Covey {
    Covey::open_with_clock(&db.path, Arc::new(ManualClock::new(NOW_MS)))
        .expect("open upgraded covey")
}

fn index_exists(connection: &Connection, name: &str) -> bool {
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
            params![name],
            |row| row.get(0),
        )
        .expect("query sqlite_master");
    count == 1
}

fn index_table(connection: &Connection, name: &str) -> String {
    connection
        .query_row(
            "SELECT tbl_name FROM sqlite_master WHERE type = 'index' AND name = ?1",
            params![name],
            |row| row.get(0),
        )
        .expect("query index table")
}

fn optional_text(connection: &Connection, sql: &str, key: &str) -> Option<String> {
    connection
        .query_row(sql, params![key], |row| row.get::<_, Option<String>>(0))
        .expect("query optional text column")
}

fn current_claim_id(connection: &Connection, subtask_id: &str) -> Option<String> {
    optional_text(
        connection,
        "SELECT current_claim_id FROM subtasks WHERE subtask_id = ?1",
        subtask_id,
    )
}

fn active_subtask_id(connection: &Connection, session_token: &str) -> Option<String> {
    optional_text(
        connection,
        "SELECT active_subtask_id FROM sessions WHERE session_token = ?1",
        session_token,
    )
}

fn claim_state(connection: &Connection, claim_id: &str) -> String {
    connection
        .query_row(
            "SELECT state FROM claims WHERE claim_id = ?1",
            params![claim_id],
            |row| row.get(0),
        )
        .expect("read claim state")
}

fn claim_updated_at(connection: &Connection, claim_id: &str) -> i64 {
    connection
        .query_row(
            "SELECT updated_at FROM claims WHERE claim_id = ?1",
            params![claim_id],
            |row| row.get(0),
        )
        .expect("read claim updated_at")
}

fn subtask_state(connection: &Connection, subtask_id: &str) -> String {
    connection
        .query_row(
            "SELECT state FROM subtasks WHERE subtask_id = ?1",
            params![subtask_id],
            |row| row.get(0),
        )
        .expect("read subtask state")
}

fn suffix(subtask_id: &str) -> &str {
    subtask_id
        .strip_prefix("sub-")
        .expect("seeded subtask ids carry the sub- prefix")
}

fn claim_id_for(subtask_id: &str) -> String {
    format!("claim-{}", suffix(subtask_id))
}

fn session_token_for(subtask_id: &str) -> String {
    format!("session-{}", suffix(subtask_id))
}

fn typed_state(state: &str) -> SubtaskState {
    match state {
        "available" => SubtaskState::Available,
        "applied" => SubtaskState::Applied,
        "completed" => SubtaskState::Completed,
        "failed" => SubtaskState::Failed,
        "abandoned" => SubtaskState::Abandoned,
        "decided" => SubtaskState::Decided,
        "claimed" => SubtaskState::Claimed,
        "in_progress" => SubtaskState::InProgress,
        "review_pending" => SubtaskState::ReviewPending,
        other => panic!("unexpected seeded state {other}"),
    }
}

fn seeded_subtask_ids() -> Vec<&'static str> {
    let mut ids = SEEDED_WORK
        .iter()
        .map(|(subtask_id, _, _)| *subtask_id)
        .collect::<Vec<_>>();
    ids.push(DECIDED_SUBTASK);
    ids
}

fn assert_guard_refused(result: rusqlite::Result<usize>, expected: &str) {
    match result {
        Ok(rows) => panic!("expected the guard to refuse the write, it wrote {rows} row(s)"),
        Err(error) => assert!(
            error.to_string().contains(expected),
            "expected a guard refusal mentioning {expected:?}, got {error}"
        ),
    }
}

/// Raw subtask insert for the post-042 guard tests.
fn insert_subtask(
    connection: &Connection,
    subtask_id: &str,
    state: &str,
    claim_id: Option<&str>,
) -> rusqlite::Result<usize> {
    connection.execute(
        "INSERT INTO subtasks (
             subtask_id, meta_task_id, title, kind, review_target_subtask_id,
             review_target_artifact_digest, state, current_claim_id, artifact_digest,
             priority, completion_policy, routing_key, created_at, updated_at
         ) VALUES (?1, 'meta-settlement', ?2, 'work', NULL, NULL, ?3, ?4, NULL,
                   100, 'direct', 'default', ?5, ?5)",
        params![
            subtask_id,
            format!("guard {state}"),
            state,
            claim_id,
            NOW_MS
        ],
    )
}

/// Raw operator blocker insert for the coherence tests.
fn insert_blocker(
    connection: &Connection,
    blocker_id: &str,
    state: &str,
    resolved_reason: Option<&str>,
    resolved_by_session: Option<&str>,
    resolved_at: Option<i64>,
) -> rusqlite::Result<usize> {
    connection.execute(
        "INSERT INTO operator_blockers (
             blocker_id, openspec_change_id, target_kind, subtask_id, queue_id,
             artifact_digest, reason, source_evidence_id, recorded_by_session,
             created_at, updated_at, state, resolved_reason, resolved_by_session,
             resolved_at
         ) VALUES (?1, 'migration-042', 'subtask', 'sub-claimed', NULL, NULL,
                   'blocked on operator input', NULL, 'session-available',
                   ?2, ?2, ?3, ?4, ?5, ?6)",
        params![
            blocker_id,
            NOW_MS,
            state,
            resolved_reason,
            resolved_by_session,
            resolved_at
        ],
    )
}

/// Writes the rows a pre-042 store holds: every detached subtask names a held
/// claim, and every seeded session points at the subtask it owns. The pre-042
/// table CHECK already forces `completed` and `failed` subtasks claim-free, so
/// for those two states only the claim row and the session pointer leak.
fn seed_pre_settlement_rows(connection: &Connection) {
    for subtask_id in seeded_subtask_ids() {
        connection
            .execute(
                "INSERT INTO sessions (
                     session_token, agent_principal_id, agent_instance_id, role, state,
                     active_subtask_id, last_heartbeat_at, last_heartbeat_tick,
                     created_at, updated_at
                 ) VALUES (?1, ?1, 'instance-1', 'orchestrator', 'active', NULL, 1, 1, 1, 1)",
                params![session_token_for(subtask_id)],
            )
            .expect("seed session");
    }
    connection
        .execute(
            "INSERT INTO meta_tasks (
                 meta_task_id, prompt_text, state, created_by, created_at, updated_at
             ) VALUES ('meta-settlement', 'settlement invariants', 'active',
                       'session-available', 1, 1)",
            [],
        )
        .expect("seed meta task");
    for (subtask_id, state, completion_policy) in SEEDED_WORK {
        connection
            .execute(
                "INSERT INTO subtasks (
                     subtask_id, meta_task_id, title, kind, review_target_subtask_id,
                     review_target_artifact_digest, state, current_claim_id,
                     artifact_digest, priority, completion_policy, routing_key,
                     created_at, updated_at
                 ) VALUES (?1, 'meta-settlement', ?2, 'work', NULL, NULL, ?3, NULL,
                           NULL, 100, ?4, 'default', 1, 1)",
                params![
                    subtask_id,
                    format!("seeded {state} subtask"),
                    state,
                    completion_policy
                ],
            )
            .expect("seed work subtask");
    }
    connection
        .execute(
            "INSERT INTO subtasks (
                 subtask_id, meta_task_id, title, kind, review_target_subtask_id,
                 review_target_artifact_digest, state, current_claim_id, artifact_digest,
                 priority, completion_policy, routing_key, created_at, updated_at
             ) VALUES ('sub-decided', 'meta-settlement', 'seeded decided review subtask',
                       'review', 'sub-available', 'blake3:review-target', 'decided', NULL,
                       NULL, 100, 'reviewed', 'default', 1, 1)",
            [],
        )
        .expect("seed decided review subtask");
    for subtask_id in seeded_subtask_ids() {
        connection
            .execute(
                "INSERT INTO claims (
                     claim_id, subtask_id, owner_session_token, fence_seq,
                     lease_deadline, state, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, 1, ?4, 'held', ?5, ?5)",
                params![
                    claim_id_for(subtask_id),
                    subtask_id,
                    session_token_for(subtask_id),
                    NOW_MS + 30_000,
                    NOW_MS
                ],
            )
            .expect("seed held claim");
    }
    connection
        .execute(
            "UPDATE claims SET updated_at = ?1 WHERE claim_id = 'claim-available'",
            params![FUTURE_MS],
        )
        .expect("date one held claim ahead of the wall clock");
    connection
        .execute_batch(
            "INSERT INTO artifacts (
                 artifact_digest, artifact_kind, base_rev, produced_by_subtask_id,
                 produced_by_session, manifest_path, changed_paths_digest, created_at
             ) VALUES
                 ('blake3:applied-artifact', 'patch_bundle', 'rev-base', 'sub-applied',
                  'session-applied', 'artifacts/applied/manifest.json',
                  'blake3:changed-paths', 1),
                 ('blake3:review-pending-artifact', 'patch_bundle', 'rev-base',
                  'sub-review-pending', 'session-review-pending',
                  'artifacts/review-pending/manifest.json', 'blake3:changed-paths', 1);",
        )
        .expect("seed artifacts");
    for (subtask_id, state, _) in SEEDED_WORK {
        if matches!(state, "completed" | "failed") {
            continue;
        }
        connection
            .execute(
                "UPDATE subtasks SET current_claim_id = ?2 WHERE subtask_id = ?1",
                params![subtask_id, claim_id_for(subtask_id)],
            )
            .expect("attach the leaked claim");
    }
    connection
        .execute_batch(
            "UPDATE subtasks SET current_claim_id = 'claim-decided'
             WHERE subtask_id = 'sub-decided';
             UPDATE subtasks SET artifact_digest = 'blake3:applied-artifact'
             WHERE subtask_id = 'sub-applied';
             UPDATE subtasks SET artifact_digest = 'blake3:review-pending-artifact'
             WHERE subtask_id = 'sub-review-pending';",
        )
        .expect("attach the decided claim and the artifacts");
    for subtask_id in seeded_subtask_ids() {
        connection
            .execute(
                "UPDATE sessions SET active_subtask_id = ?2 WHERE session_token = ?1",
                params![session_token_for(subtask_id), subtask_id],
            )
            .expect("point the session at its subtask");
    }
}

#[test]
fn pre_042_database_leaked_claims_are_repaired() {
    let db = pre_042_database();
    let conn = &db.connection;

    for (subtask_id, state, _) in SEEDED_WORK {
        let claim = claim_id_for(subtask_id);
        let session = session_token_for(subtask_id);
        assert_eq!(claim_state(conn, &claim), "held", "{state} claim");
        let pointer = current_claim_id(conn, subtask_id);
        if matches!(state, "completed" | "failed") {
            assert_eq!(pointer, None, "{state} cannot name a claim before 042");
        } else {
            assert_eq!(pointer.as_deref(), Some(claim.as_str()), "{state} pointer");
        }
        assert_eq!(
            active_subtask_id(conn, &session).as_deref(),
            Some(subtask_id),
            "{state} session pointer"
        );
    }
    let decided_claim = claim_id_for(DECIDED_SUBTASK);
    assert_eq!(claim_state(conn, &decided_claim), "held");
    let decided_pointer = current_claim_id(conn, DECIDED_SUBTASK);
    assert_eq!(decided_pointer.as_deref(), Some(decided_claim.as_str()));

    let covey = upgrade(&db);

    for (subtask_id, state, _) in SEEDED_WORK {
        let claim = claim_id_for(subtask_id);
        let session = session_token_for(subtask_id);
        let status = covey.subtask_status(subtask_id).expect("settled subtask");
        assert_eq!(status.subtask().state(), typed_state(state));
        let loaded_session = covey.session_status(&session).expect("settled session");
        if CARRIED_STATES.contains(&state) {
            assert_eq!(claim_state(conn, &claim), "held", "{state} claim");
            let pointer = current_claim_id(conn, subtask_id);
            assert_eq!(pointer.as_deref(), Some(claim.as_str()), "{state} pointer");
            let session_pointer = active_subtask_id(conn, &session);
            assert_eq!(
                session_pointer.as_deref(),
                Some(subtask_id),
                "{state} session"
            );
            assert_eq!(
                status.claim().map(|claim| claim.state()),
                Some(ClaimState::Held)
            );
            let active = status.subtask().active_claim_id().map(|id| id.as_str());
            assert_eq!(active, Some(claim.as_str()));
            assert_eq!(
                loaded_session
                    .session()
                    .active_subtask_id()
                    .map(|id| id.as_str()),
                Some(subtask_id)
            );
        } else {
            assert_eq!(claim_state(conn, &claim), "released", "{state} claim");
            assert_eq!(current_claim_id(conn, subtask_id), None, "{state} pointer");
            assert_eq!(active_subtask_id(conn, &session), None, "{state} session");
            assert!(status.subtask().active_claim_id().is_none());
            assert!(status.claim().is_none());
            assert!(loaded_session.session().active_subtask_id().is_none());
            assert!(loaded_session.active_subtask().is_none());
        }
    }
    assert_eq!(claim_state(conn, &decided_claim), "released");
    assert_eq!(current_claim_id(conn, DECIDED_SUBTASK), None);
    assert_eq!(
        active_subtask_id(conn, &session_token_for(DECIDED_SUBTASK)),
        None
    );
    let decided = covey
        .subtask_status(DECIDED_SUBTASK)
        .expect("decided subtask");
    assert_eq!(decided.subtask().state(), SubtaskState::Decided);
    assert!(decided.claim().is_none());

    assert_eq!(claim_updated_at(conn, "claim-available"), FUTURE_MS);
    for (subtask_id, _, _) in SEEDED_WORK {
        let claim = claim_id_for(subtask_id);
        assert!(claim_updated_at(conn, &claim) >= NOW_MS);
    }

    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("integrity check");
    assert_eq!(integrity, "ok");
    let violations: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .expect("foreign key check");
    assert_eq!(violations, 0);
}

#[test]
fn detached_state_cannot_hold_a_claim_after_042() {
    let db = pre_042_database();
    let conn = &db.connection;
    let leak_claim = claim_id_for("sub-claimed");
    let before = insert_subtask(conn, "sub-leak-before-042", "available", Some(&leak_claim))
        .expect("a pre-042 detached subtask may name a claim");
    assert_eq!(before, 1);
    let before_pointer = current_claim_id(conn, "sub-leak-before-042");
    assert_eq!(before_pointer.as_deref(), Some(leak_claim.as_str()));

    let _covey = upgrade(&db);

    let repaired = current_claim_id(conn, "sub-leak-before-042");
    assert_eq!(repaired, None, "the repair drops the pre-042 pointer");

    for state in DETACHED_STATES {
        let refused = insert_subtask(conn, "sub-leak-insert", state, Some(&leak_claim));
        assert_guard_refused(refused, DETACHED_CLAIM_GUARD);
        let inserted: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM subtasks WHERE subtask_id = 'sub-leak-insert'",
                [],
                |row| row.get(0),
            )
            .expect("count refused insert rows");
        assert_eq!(inserted, 0, "{state} insert must not land");
        let updated = conn.execute(
            "UPDATE subtasks SET state = ?1, current_claim_id = ?2
             WHERE subtask_id = 'sub-claimed'",
            params![state, leak_claim],
        );
        assert_guard_refused(updated, DETACHED_CLAIM_GUARD);
        assert_eq!(subtask_state(conn, "sub-claimed"), "claimed", "{state}");
    }

    let accepted = insert_subtask(conn, "sub-guard-clean", "available", None)
        .expect("a detached subtask with no claim is accepted");
    assert_eq!(accepted, 1);
    assert_eq!(current_claim_id(conn, "sub-guard-clean"), None);
    let carried = insert_subtask(conn, "sub-guard-claimed", "claimed", Some(&leak_claim))
        .expect("a claimed subtask may name a claim");
    assert_eq!(carried, 1);
}

#[test]
fn operator_blocker_resolution_must_be_coherent() {
    let db = pre_042_database();
    let conn = &db.connection;
    insert_blocker(
        conn,
        "blocker-open-before-042",
        "open",
        Some("pre-migration repair"),
        None,
        None,
    )
    .expect("before 042 an open blocker may carry resolution metadata");

    let covey = upgrade(&db);

    let refused_open: [RefusedBlocker; 3] = [
        (
            "blocker-open-reason",
            Some("premature resolution"),
            None,
            None,
        ),
        (
            "blocker-open-session",
            None,
            Some("session-available"),
            None,
        ),
        ("blocker-open-at", None, None, Some(NOW_MS + 1)),
    ];
    for (blocker_id, reason, by_session, at) in refused_open {
        let refused = insert_blocker(conn, blocker_id, "open", reason, by_session, at);
        assert_guard_refused(refused, OPEN_BLOCKER_GUARD);
    }
    let refused_resolved: [RefusedBlocker; 3] = [
        ("blocker-resolved-empty", None, None, None),
        (
            "blocker-resolved-reason",
            Some("operator repaired"),
            None,
            None,
        ),
        (
            "blocker-resolved-time",
            Some("operator repaired"),
            Some("session-available"),
            None,
        ),
    ];
    for (blocker_id, reason, by_session, at) in refused_resolved {
        let refused = insert_blocker(conn, blocker_id, "resolved", reason, by_session, at);
        assert_guard_refused(refused, RESOLVED_BLOCKER_GUARD);
    }
    let bogus = insert_blocker(conn, "blocker-state-bogus", "closed", None, None, None);
    assert_guard_refused(bogus, BLOCKER_STATE_GUARD);

    let open = insert_blocker(conn, "blocker-open", "open", None, None, None)
        .expect("a coherent open blocker is accepted");
    assert_eq!(open, 1);
    let loaded_open = covey
        .operator_blocker("blocker-open")
        .expect("open blocker");
    assert_eq!(loaded_open.state, OperatorBlockerState::Open);
    assert!(loaded_open.resolved_reason.is_none());
    assert!(loaded_open.resolved_by_session.is_none());
    assert!(loaded_open.resolved_at.is_none());

    let resolved = insert_blocker(
        conn,
        "blocker-resolved",
        "resolved",
        Some("operator repaired the queue"),
        Some("session-available"),
        Some(NOW_MS + 1),
    )
    .expect("a coherent resolved blocker is accepted");
    assert_eq!(resolved, 1);
    let loaded = covey
        .operator_blocker("blocker-resolved")
        .expect("resolved blocker");
    assert_eq!(loaded.state, OperatorBlockerState::Resolved);
    let reason = loaded.resolved_reason.as_ref().map(|value| value.as_str());
    assert_eq!(reason, Some("operator repaired the queue"));
    let by_session = loaded
        .resolved_by_session
        .as_ref()
        .map(|value| value.as_str());
    assert_eq!(by_session, Some("session-available"));
    assert_eq!(loaded.resolved_at.map(|at| at.get()), Some(NOW_MS + 1));

    assert_guard_refused(
        conn.execute(
            "UPDATE operator_blockers SET state = 'open', resolved_reason = 'late metadata'
             WHERE blocker_id = 'blocker-resolved'",
            [],
        ),
        OPEN_BLOCKER_GUARD,
    );
    assert_guard_refused(
        conn.execute(
            "UPDATE operator_blockers SET state = 'resolved' WHERE blocker_id = 'blocker-open'",
            [],
        ),
        RESOLVED_BLOCKER_GUARD,
    );
    let coherent = conn
        .execute(
            "UPDATE operator_blockers
             SET state = 'resolved', resolved_reason = 'operator repaired later',
                 resolved_by_session = 'session-available', resolved_at = ?1,
                 updated_at = ?1
             WHERE blocker_id = 'blocker-open'",
            params![NOW_MS + 2],
        )
        .expect("a coherent resolution update is accepted");
    assert_eq!(coherent, 1);
    let reloaded = covey
        .operator_blocker("blocker-open")
        .expect("blocker reloads");
    assert_eq!(reloaded.state, OperatorBlockerState::Resolved);
    assert_eq!(reloaded.resolved_at.map(|at| at.get()), Some(NOW_MS + 2));
}

#[test]
fn prune_indexes_exist() {
    let db = pre_042_database();
    let conn = &db.connection;
    let indexes = [
        ("idx_event_log_created_at", "event_log"),
        (
            "idx_mutation_idempotency_created_at",
            "mutation_idempotency",
        ),
        (
            "idx_openspec_archive_status_change_state",
            "openspec_archive_status",
        ),
    ];
    for (name, _) in indexes {
        assert!(!index_exists(conn, name), "{name} must arrive with 042");
    }

    let _covey = upgrade(&db);

    for (name, table) in indexes {
        assert!(index_exists(conn, name), "{name} must exist after 042");
        assert_eq!(index_table(conn, name), table);
    }
}

#[test]
fn user_version_matches_migration_count() {
    let db = pre_042_database();
    let _covey = upgrade(&db);
    let conn = &db.connection;
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read schema version");
    assert_eq!(user_version, migration_sources().len() as i64);
}
