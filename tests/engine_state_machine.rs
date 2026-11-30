//! State-machine laws pinned against a live in-process engine.
//!
//! Every test here builds its own store and drives the real `Covey` verbs; the
//! assertions read the engine's typed results and the persisted rows through a
//! separate connection on the same database file.

mod support;

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use covey::{
    ArtifactKind, ClaimNextReq, ClaimReadyQueueReq, ClaimResult, ClaimSubtaskReq, CompletionPolicy,
    Covey, CoveyError, CreateWorkSubtaskReq, DecideReviewReq, ExitSessionReq, IdempotencyKey,
    ManualClock, PublishArtifactReq, ReadyQueueState, ReconcileApplyQueueReq,
    RecordPermissiveLandingReceiptReq, RecordRuntimeAttestationReq, RegisterSessionReq,
    ReleaseClaimReq, RequestReservationReq, RequestReviewReq, ReviewVerdict, ScopeClass,
    SessionRole, SessionState, StartSubtaskReq, SubmitMetaTaskReq, SubtaskState,
    SupersedeQueueItemReq, WorkflowProfile,
};
use rusqlite::{Connection, ToSql};
use tempfile::TempDir;

static NEXT_IDEMPOTENCY_KEY: AtomicUsize = AtomicUsize::new(1);

struct Rig {
    _dir: TempDir,
    db_path: PathBuf,
    clock: Arc<ManualClock>,
}

impl Rig {
    fn new() -> Self {
        support::enable_info_logging();
        let dir = TempDir::new().expect("tempdir");
        Self {
            db_path: dir.path().join("covey.db"),
            _dir: dir,
            clock: Arc::new(ManualClock::new(1_700_000_000_000)),
        }
    }

    /// Opens the store with the default workflow profile.
    fn covey(&self) -> Covey {
        Covey::open_with_clock(&self.db_path, self.clock.clone()).expect("open covey")
    }

    /// Opens the same store with an explicit workflow profile.
    fn covey_with(&self, workflow: WorkflowProfile) -> Covey {
        Covey::open_with_clock_and_workflow(&self.db_path, self.clock.clone(), workflow)
            .expect("open covey with workflow")
    }

    /// A second connection on the same database file, for row-level assertions.
    fn db(&self) -> Connection {
        Connection::open(&self.db_path).expect("open test db")
    }
}

fn id_key(label: &str) -> IdempotencyKey {
    IdempotencyKey::parse(format!(
        "{label}-{}",
        NEXT_IDEMPOTENCY_KEY.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("valid idempotency key")
}

fn register(covey: &Covey, principal: &str, role: SessionRole) -> String {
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

fn attest(covey: &Covey, session_token: &str) {
    covey
        .record_runtime_attestation(
            RecordRuntimeAttestationReq::try_from_parts(
                session_token.to_owned(),
                "covey-test",
                "test-model",
                format!("provider-run-{session_token}"),
                "covey-test-provider",
                Some(format!("pid-{session_token}")),
                None,
                format!("blake3:{session_token}-transcript"),
                1_700_000_000_000,
                1_700_000_000_000,
                format!("record-runtime-attestation-{session_token}"),
            )
            .expect("valid runtime attestation request"),
        )
        .expect("record runtime attestation");
}

fn text(conn: &Connection, sql: &str, values: &[&dyn ToSql]) -> Option<String> {
    conn.query_row(sql, values, |row| row.get::<_, Option<String>>(0))
        .expect("scalar text query")
}

fn count(conn: &Connection, sql: &str, values: &[&dyn ToSql]) -> i64 {
    conn.query_row(sql, values, |row| row.get::<_, i64>(0))
        .expect("scalar count query")
}

/// One work subtask claimed, started, and still held by its producer.
struct StartedWork {
    orchestrator: String,
    meta_task_id: String,
    work_subtask_id: String,
    producer: String,
    producer_claim: ClaimResult,
}

fn seed_started_work(covey: &Covey, label: &str, policy: CompletionPolicy) -> StartedWork {
    let orchestrator = register(
        covey,
        &format!("orchestrator-{label}"),
        SessionRole::Orchestrator,
    );
    let producer_principal = format!("worker-{label}");
    let producer = register(covey, &producer_principal, SessionRole::Executor);
    let meta_task_id = covey
        .submit_meta_task(
            SubmitMetaTaskReq::try_from_raw_parts(
                orchestrator.clone(),
                format!("{label} state machine law"),
                id_key("submit-meta-task"),
            )
            .expect("valid submit-meta-task request"),
        )
        .expect("submit meta task");
    let work_subtask_id = covey
        .create_work_subtask(
            CreateWorkSubtaskReq::try_from_raw_parts(
                orchestrator.clone(),
                meta_task_id.clone(),
                Some(format!("{label}_work")),
                format!("{label} work"),
                1,
                policy,
                "default",
                id_key("create-subtask"),
            )
            .expect("valid create-work-subtask request"),
        )
        .expect("create work subtask");
    let producer_claim = claim_and_start(covey, &producer, &work_subtask_id);
    StartedWork {
        orchestrator,
        meta_task_id,
        work_subtask_id,
        producer,
        producer_claim,
    }
}

fn claim_and_start(covey: &Covey, session: &str, subtask_id: &str) -> ClaimResult {
    let claim = covey
        .claim_subtask(
            ClaimSubtaskReq::try_from_raw_parts(
                session,
                subtask_id,
                60_000,
                id_key("claim-subtask"),
            )
            .expect("valid claim-subtask request"),
        )
        .expect("claim subtask");
    covey
        .start_subtask(
            StartSubtaskReq::try_from_raw_parts(
                session,
                claim.claim_id.clone(),
                claim.fence_seq,
                id_key("start-subtask"),
            )
            .expect("valid start-subtask request"),
        )
        .expect("start subtask");
    claim
}

fn release(covey: &Covey, session: &str, claim: &ClaimResult) {
    covey
        .release_claim(
            ReleaseClaimReq::try_from_raw_parts(
                session,
                claim.claim_id.clone(),
                claim.fence_seq,
                id_key("release-claim"),
            )
            .expect("valid release-claim request"),
        )
        .expect("release claim");
}

fn publish(covey: &Covey, work: &StartedWork, digest_label: &str, kind: ArtifactKind) -> String {
    let digest = format!("blake3:{digest_label}");
    covey
        .publish_artifact(
            PublishArtifactReq::try_from_raw_parts(
                work.producer.clone(),
                work.producer_claim.claim_id.clone(),
                work.producer_claim.fence_seq,
                digest.clone(),
                kind,
                "base".into(),
                format!("{digest_label}.json"),
                format!("blake3:{digest_label}_paths"),
                id_key("publish-artifact"),
            )
            .expect("valid publish-artifact request"),
        )
        .expect("publish artifact");
    digest
}

fn request_review(
    covey: &Covey,
    work: &StartedWork,
    digest: &str,
    review_subtask_id: &str,
) -> String {
    covey
        .request_review(
            RequestReviewReq::try_from_raw_parts(
                work.producer.clone(),
                work.work_subtask_id.clone(),
                digest,
                Some(review_subtask_id.to_owned()),
                1,
                id_key("request-review"),
            )
            .expect("valid request-review request"),
        )
        .expect("request review")
}

fn decide(
    covey: &Covey,
    reviewer: &str,
    review_id: &str,
    claim: &ClaimResult,
    verdict: ReviewVerdict,
    findings_label: &str,
) {
    covey
        .decide_review(
            DecideReviewReq::try_from_raw_parts(
                reviewer,
                review_id.to_owned(),
                claim.claim_id.clone(),
                claim.fence_seq,
                verdict,
                format!("blake3:{findings_label}"),
                id_key("decide-review"),
            )
            .expect("valid decide-review request"),
        )
        .expect("decide review");
}

/// A work subtask whose artifact is published and whose review is claimed and
/// started, with no verdict recorded yet.
struct PendingReview {
    orchestrator: String,
    work_subtask_id: String,
    producer: String,
    producer_claim: ClaimResult,
    reviewer: String,
    review_id: String,
    review_claim: ClaimResult,
}

fn seed_pending_review(
    covey: &Covey,
    label: &str,
    policy: CompletionPolicy,
    kind: ArtifactKind,
) -> PendingReview {
    let work = seed_started_work(covey, label, policy);
    let digest = publish(covey, &work, &format!("{label}_artifact"), kind);
    let review_subtask_id = format!("{label}_review");
    let review_id = request_review(covey, &work, &digest, &review_subtask_id);
    let reviewer = register(covey, &format!("reviewer-{label}"), SessionRole::Reviewer);
    attest(covey, &reviewer);
    let review_claim = claim_and_start(covey, &reviewer, &review_subtask_id);
    PendingReview {
        orchestrator: work.orchestrator,
        work_subtask_id: work.work_subtask_id,
        producer: work.producer,
        producer_claim: work.producer_claim,
        reviewer,
        review_id,
        review_claim,
    }
}

/// A released review claim must not leave its review round bound to the
/// reviewer that let go: the next reviewer to start the round owns the row.
#[test]
fn released_review_claim_is_reclaimable_by_a_second_reviewer() {
    let rig = Rig::new();
    let covey = rig.covey();
    let work = seed_started_work(&covey, "release_reclaim", CompletionPolicy::CanonicalApply);
    let digest = publish(
        &covey,
        &work,
        "release_reclaim_artifact",
        ArtifactKind::PatchBundle,
    );
    let review_subtask_id = "release_reclaim_review";
    let review_id = request_review(&covey, &work, &digest, review_subtask_id);

    let first_reviewer = register(&covey, "reviewer-first", SessionRole::Reviewer);
    let first_claim = claim_and_start(&covey, &first_reviewer, review_subtask_id);
    let db = rig.db();
    assert_eq!(
        text(
            &db,
            "SELECT reviewer_session FROM reviews WHERE review_id = ?1",
            &[&review_id]
        )
        .as_deref(),
        Some(first_reviewer.as_str()),
        "the claiming reviewer owns the review round it started"
    );

    release(&covey, &first_reviewer, &first_claim);

    let second_reviewer = register(&covey, "reviewer-second", SessionRole::Reviewer);
    let second_claim = claim_and_start(&covey, &second_reviewer, review_subtask_id);

    assert_eq!(
        text(
            &db,
            "SELECT reviewer_session FROM reviews WHERE review_id = ?1",
            &[&review_id]
        )
        .as_deref(),
        Some(second_reviewer.as_str()),
        "a review round released by one reviewer is owned by the reviewer that re-claims it"
    );
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM claims WHERE subtask_id = ?1 AND state = 'held'",
            &[&review_subtask_id]
        ),
        1,
        "exactly one claim is held on the review subtask"
    );
    assert_eq!(
        text(
            &db,
            "SELECT owner_session_token FROM claims WHERE subtask_id = ?1 AND state = 'held'",
            &[&review_subtask_id]
        )
        .as_deref(),
        Some(second_reviewer.as_str()),
        "the single held claim belongs to the second reviewer"
    );
    assert_eq!(
        covey
            .subtask_status(review_subtask_id)
            .expect("review subtask status")
            .subtask()
            .state(),
        SubtaskState::InProgress
    );
    assert_eq!(second_claim.subtask_id.as_str(), review_subtask_id);
}

/// A superseded apply item must never come back: neither the claim scan nor the
/// reconciler may manufacture a fresh queue row for the same artifact, and the
/// work subtask that named it must leave the apply queue.
#[test]
fn superseded_queue_item_is_never_auto_requeued() {
    let rig = Rig::new();
    let covey = rig.covey();
    let pending = seed_pending_review(
        &covey,
        "superseded_queue",
        CompletionPolicy::CanonicalApply,
        ArtifactKind::PatchBundle,
    );
    decide(
        &covey,
        &pending.reviewer,
        &pending.review_id,
        &pending.review_claim,
        ReviewVerdict::Approve,
        "superseded_queue_findings",
    );

    let queued = covey.fetch_ready_queue(10).expect("ready queue");
    assert_eq!(queued.len(), 1, "approval enqueues exactly one apply item");
    let queue_id = queued[0].queue_id().to_owned();
    let artifact_digest = queued[0].artifact_digest().to_owned();
    assert_eq!(
        covey
            .ready_queue_item(&queue_id)
            .expect("queue item")
            .state(),
        ReadyQueueState::Queued
    );

    covey
        .supersede_queue_item(
            SupersedeQueueItemReq::try_from_raw_parts(
                pending.orchestrator.clone(),
                queue_id.clone(),
                id_key("supersede-queue-item"),
            )
            .expect("valid supersede-queue-item request"),
        )
        .expect("supersede queue item");

    let db = rig.db();
    assert_eq!(
        covey
            .ready_queue_item(&queue_id)
            .expect("superseded queue item")
            .state(),
        ReadyQueueState::Superseded,
        "the superseded row keeps its state"
    );
    assert_eq!(
        text(
            &db,
            "SELECT state FROM subtasks WHERE subtask_id = ?1",
            &[&pending.work_subtask_id]
        )
        .as_deref(),
        Some("abandoned"),
        "the work subtask of a superseded artifact leaves the apply queue"
    );
    assert_eq!(
        covey
            .subtask_status(&pending.work_subtask_id)
            .expect("work status")
            .subtask()
            .state(),
        SubtaskState::Abandoned
    );

    let gate = register(&covey, "apply-gate-superseded", SessionRole::ApplyGate);
    let claimed = covey
        .claim_next_ready_queue_item(
            ClaimReadyQueueReq::try_from_raw_parts(&gate, 60_000, id_key("claim-ready-queue"))
                .expect("valid claim-ready-queue request"),
        )
        .expect("claim next ready queue item");
    assert!(
        claimed.is_none(),
        "a superseded item is not claimable, got {claimed:?}"
    );

    let reconciled = covey
        .reconcile_apply_queue(
            ReconcileApplyQueueReq::try_from_raw_parts(
                pending.orchestrator.clone(),
                id_key("reconcile-apply-queue"),
            )
            .expect("valid reconcile-apply-queue request"),
        )
        .expect("reconcile apply queue");
    assert_eq!(
        reconciled.enqueued_count(),
        0,
        "reconciliation re-enqueues nothing for a superseded artifact"
    );
    assert!(reconciled.queue_ids.is_empty());
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM ready_queue WHERE subtask_id = ?1 AND artifact_digest = ?2 \
             AND state IN ('queued', 'in_flight')",
            &[&pending.work_subtask_id, &artifact_digest]
        ),
        0,
        "no claimable queue row exists for the superseded artifact"
    );
}

/// Publishing a replacement artifact supersedes the open review round it
/// replaces, and the orphaned round can never be claimed.
#[test]
fn publishing_a_new_artifact_supersedes_the_open_review_without_wedging() {
    let rig = Rig::new();
    let covey = rig.covey();
    let work = seed_started_work(
        &covey,
        "publish_supersede",
        CompletionPolicy::CanonicalApply,
    );
    let first_digest = publish(
        &covey,
        &work,
        "publish_supersede_a",
        ArtifactKind::PatchBundle,
    );
    let review_subtask_id = "publish_supersede_review";
    let review_id = request_review(&covey, &work, &first_digest, review_subtask_id);
    assert_eq!(
        covey
            .subtask_status(review_subtask_id)
            .expect("review status")
            .subtask()
            .state(),
        SubtaskState::Available
    );

    let second_digest = publish(
        &covey,
        &work,
        "publish_supersede_b",
        ArtifactKind::PatchBundle,
    );
    assert_ne!(first_digest, second_digest);

    let db = rig.db();
    assert_eq!(
        text(
            &db,
            "SELECT state FROM reviews WHERE review_id = ?1",
            &[&review_id]
        )
        .as_deref(),
        Some("superseded"),
        "the review of the replaced artifact is superseded"
    );
    let orphan_state = covey
        .subtask_status(review_subtask_id)
        .expect("orphan review status")
        .subtask()
        .state();
    assert_ne!(
        orphan_state,
        SubtaskState::Available,
        "a superseded review round is not available work"
    );
    assert_eq!(orphan_state, SubtaskState::Abandoned);
    assert_eq!(
        count(
            &db,
            "SELECT COUNT(*) FROM claims WHERE subtask_id = ?1 AND state = 'held'",
            &[&review_subtask_id]
        ),
        0,
        "the orphaned review subtask holds no claim"
    );

    let reviewer = register(&covey, "reviewer-orphan", SessionRole::Reviewer);
    let next = covey
        .claim_next_subtask(
            ClaimNextReq::try_from_raw_parts(&reviewer, 60_000, id_key("claim-next-review"))
                .expect("valid claim-next request"),
        )
        .expect("claim next subtask");
    assert!(
        next.is_none(),
        "the orphaned review round is not offered to a reviewer, got {next:?}"
    );
    let direct = covey.claim_subtask(
        ClaimSubtaskReq::try_from_raw_parts(
            &reviewer,
            review_subtask_id,
            60_000,
            id_key("claim-orphan-review"),
        )
        .expect("valid claim-subtask request"),
    );
    assert!(
        matches!(direct, Err(CoveyError::IllegalTransition { .. })),
        "naming the orphaned review subtask directly is refused, got {direct:?}"
    );
    assert_eq!(
        covey
            .meta_task_status(&work.meta_task_id)
            .expect("meta task status")
            .meta_task()
            .state(),
        covey::MetaTaskState::Active,
        "the meta task stays schedulable instead of wedging on the orphan"
    );
}

/// A session idempotency key that registered a session which has since exited
/// must never be replayed as that exited session.
#[test]
fn ensure_session_after_exit_never_returns_an_exited_session() {
    let rig = Rig::new();
    let covey = rig.covey();
    let principal = "reconnecting-agent";
    let key = id_key("ensure-after-exit");
    let request = RegisterSessionReq::try_from_raw_parts(
        principal,
        format!("{principal}-instance"),
        SessionRole::Executor,
        key.clone(),
    )
    .expect("valid registration request");

    let registered = covey
        .register_session(request.clone())
        .expect("register session");
    let exited_token = registered.session_token.to_string();
    covey
        .exit_session(
            ExitSessionReq::try_from_raw_parts(&exited_token, id_key("exit-session"))
                .expect("valid exit-session request"),
        )
        .expect("exit session");
    assert_eq!(
        covey
            .session_status(&exited_token)
            .expect("exited session status")
            .session()
            .state(),
        SessionState::Exited
    );

    let ensured = covey
        .ensure_session(request)
        .expect("ensure session after exit");
    let fresh_token = ensured.session.session_token.to_string();
    assert!(ensured.registered, "the ensure registered a new session");
    assert_ne!(
        fresh_token, exited_token,
        "ensure_session does not hand back the exited session"
    );
    assert_eq!(
        covey
            .session_status(&fresh_token)
            .expect("fresh session status")
            .session()
            .state(),
        SessionState::Active,
        "the session returned by ensure_session is active"
    );
    assert_eq!(
        text(
            &rig.db(),
            "SELECT state FROM sessions WHERE session_token = ?1",
            &[&fresh_token]
        )
        .as_deref(),
        Some("active")
    );
}

/// Every terminal review outcome releases the producer's hold: the claim, the
/// session's active-subtask pointer, and the subtask's reservations.
#[test]
fn terminal_review_outcomes_release_the_producer_hold() {
    let rig = Rig::new();
    let covey = rig.covey();
    let db = rig.db();

    // (a) a reviewed-policy approval completes the work
    let completed = seed_pending_review(
        &covey,
        "terminal_completed",
        CompletionPolicy::Reviewed,
        ArtifactKind::FindingsBundle,
    );
    reserve_for(&covey, &completed.orchestrator, &completed.work_subtask_id);
    assert_producer_held(&db, &completed);
    decide(
        &covey,
        &completed.reviewer,
        &completed.review_id,
        &completed.review_claim,
        ReviewVerdict::Approve,
        "terminal_completed_findings",
    );
    assert_eq!(
        covey
            .subtask_status(&completed.work_subtask_id)
            .expect("completed work status")
            .subtask()
            .state(),
        SubtaskState::Completed
    );
    assert_producer_released(&db, &completed);

    // (b) canonical-apply approval of a non-applyable artifact lands directly
    let applied = seed_pending_review(
        &covey,
        "terminal_applied",
        CompletionPolicy::CanonicalApply,
        ArtifactKind::VerificationBundle,
    );
    reserve_for(&covey, &applied.orchestrator, &applied.work_subtask_id);
    assert_producer_held(&db, &applied);
    decide(
        &covey,
        &applied.reviewer,
        &applied.review_id,
        &applied.review_claim,
        ReviewVerdict::Approve,
        "terminal_applied_findings",
    );
    assert_eq!(
        covey
            .subtask_status(&applied.work_subtask_id)
            .expect("applied work status")
            .subtask()
            .state(),
        SubtaskState::Applied
    );
    assert_producer_released(&db, &applied);

    // (c) changes requested hands the work back to be repaired
    let rejected = seed_pending_review(
        &covey,
        "terminal_changes",
        CompletionPolicy::CanonicalApply,
        ArtifactKind::PatchBundle,
    );
    reserve_for(&covey, &rejected.orchestrator, &rejected.work_subtask_id);
    assert_producer_held(&db, &rejected);
    decide(
        &covey,
        &rejected.reviewer,
        &rejected.review_id,
        &rejected.review_claim,
        ReviewVerdict::ChangesRequested,
        "terminal_changes_findings",
    );
    assert_eq!(
        covey
            .subtask_status(&rejected.work_subtask_id)
            .expect("changes-requested work status")
            .subtask()
            .state(),
        SubtaskState::ChangesRequested
    );
    assert_producer_released(&db, &rejected);
}

fn reserve_for(covey: &Covey, orchestrator: &str, work_subtask_id: &str) {
    covey
        .request_reservation(
            RequestReservationReq::try_from_raw_parts(
                orchestrator,
                work_subtask_id,
                ScopeClass::ExactPath,
                format!("src/{work_subtask_id}.rs"),
                Vec::new(),
                60_000,
                id_key("request-reservation"),
            )
            .expect("valid request-reservation request"),
        )
        .expect("request reservation");
}

fn assert_producer_held(db: &Connection, pending: &PendingReview) {
    let claim_id = pending.producer_claim.claim_id.as_str();
    let producer = pending.producer.as_str();
    let subtask_id = pending.work_subtask_id.as_str();
    assert_eq!(
        text(
            db,
            "SELECT state FROM claims WHERE claim_id = ?1",
            &[&claim_id]
        )
        .as_deref(),
        Some("held"),
        "the producer holds its claim while the review is open"
    );
    assert_eq!(
        text(
            db,
            "SELECT active_subtask_id FROM sessions WHERE session_token = ?1",
            &[&producer]
        )
        .as_deref(),
        Some(subtask_id)
    );
    assert!(
        count(
            db,
            "SELECT COUNT(*) FROM reservations WHERE owner_subtask_id = ?1 AND state = 'active'",
            &[&subtask_id]
        ) > 0,
        "the producer's subtask holds active reservations before the decision"
    );
}

fn assert_producer_released(db: &Connection, pending: &PendingReview) {
    let claim_id = pending.producer_claim.claim_id.as_str();
    let producer = pending.producer.as_str();
    let subtask_id = pending.work_subtask_id.as_str();
    let claim_state = text(
        db,
        "SELECT state FROM claims WHERE claim_id = ?1",
        &[&claim_id],
    );
    assert_ne!(
        claim_state.as_deref(),
        Some("held"),
        "a terminal review outcome releases the producer's claim"
    );
    assert_eq!(
        text(
            db,
            "SELECT active_subtask_id FROM sessions WHERE session_token = ?1",
            &[&producer]
        ),
        None,
        "the producer session holds no active subtask after the decision"
    );
    assert_eq!(
        count(
            db,
            "SELECT COUNT(*) FROM reservations WHERE owner_subtask_id = ?1 AND state != 'released'",
            &[&subtask_id]
        ),
        0,
        "the producer's reservations are released by the decision"
    );
}

/// The permissive-landing shortcut is a per-profile opt-in: the default profile
/// refuses the receipt, and a profile that enables it settles the work.
#[test]
fn permissive_landing_requires_an_enabled_profile() {
    let rig = Rig::new();
    let default_covey = rig.covey();
    let pending = seed_pending_review(
        &default_covey,
        "permissive_profile",
        CompletionPolicy::CanonicalApply,
        ArtifactKind::PatchBundle,
    );
    let receipt_digest = "blake3:1111111111111111111111111111111111111111111111111111111111111111";
    // Reusing one key across both profiles proves the refusal records nothing.
    let key = id_key("record-permissive-landing");
    let receipt = |covey: &Covey| {
        covey.record_permissive_landing_receipt(
            RecordPermissiveLandingReceiptReq::try_from_raw_parts(
                pending.reviewer.clone(),
                pending.review_id.clone(),
                pending.review_claim.claim_id.clone(),
                pending.review_claim.fence_seq,
                "blake3:permissive_profile_artifact",
                "blake3:permissive_profile_findings",
                "refs/heads/main",
                None,
                receipt_digest,
                key.clone(),
            )
            .expect("valid permissive landing request"),
        )
    };

    let refused = receipt(&default_covey);
    match &refused {
        Err(CoveyError::CompletionPolicyViolation { operation, .. }) => assert!(
            operation.contains("permissive_landing"),
            "the refusal names the disabled permissive-landing gate, got {operation}"
        ),
        other => panic!("the default profile refuses a permissive landing, got {other:?}"),
    }
    assert_eq!(
        count(
            &rig.db(),
            "SELECT COUNT(*) FROM permissive_landing_receipts WHERE review_id = ?1",
            &[&pending.review_id]
        ),
        0,
        "a refused receipt writes no evidence row"
    );

    let permissive = rig.covey_with(WorkflowProfile {
        permissive_landing: true,
        ..WorkflowProfile::default()
    });
    let decision = receipt(&permissive).expect("a permissive profile records the receipt");
    assert_eq!(decision.review_id().as_str(), pending.review_id);
    assert_eq!(
        permissive
            .subtask_status(&pending.work_subtask_id)
            .expect("permissive work status")
            .subtask()
            .state(),
        SubtaskState::Applied
    );
    let receipt_artifact = "blake3:permissive_profile_artifact";
    assert_eq!(
        count(
            &rig.db(),
            "SELECT COUNT(*) FROM permissive_landing_receipts \
             WHERE review_id = ?1 AND artifact_digest = ?2",
            &[&pending.review_id, &receipt_artifact]
        ),
        1
    );
    assert!(
        permissive
            .ready_queue_candidates(10)
            .expect("ready queue candidates")
            .is_empty(),
        "a permissive landing settles without the apply queue"
    );
    assert_eq!(
        text(
            &rig.db(),
            "SELECT state FROM reviews WHERE review_id = ?1",
            &[&pending.review_id]
        )
        .as_deref(),
        Some("decided")
    );
}
