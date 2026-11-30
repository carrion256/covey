use std::time::Instant;

use rusqlite::{Transaction, params};
use serde::Serialize;

use crate::{
    Covey,
    error::{CoveyError, Result},
    model::{
        CompletionPolicy, CreateSubtaskRequest, CreateWorkSubtaskReq, EventType, ObjectType,
        RoutingKey, SessionRole, SubtaskId, SubtaskKind, SubtaskState, completion_policy_name,
        subtask_kind_name, subtask_state_name,
    },
    queries::load_subtask_tx,
    store::{append_session_event, refresh_meta_task_state},
    validators::{
        MAX_OBJECT_ID_LEN, MAX_TITLE_LEN, ensure_length, ensure_meta_task_exists,
        ensure_meta_task_is_schedulable, normalize_subtask_dependencies, subtask_exists,
    },
};

/// Provenance recorded in `subtask_dependencies.source_ref` by the create path,
/// which is the local CLI's writer (importers record their own source refs).
const DEPENDENCY_SOURCE_REF: &str = "cli";

impl Covey {
    /// Creates work using the opened workflow profile.
    ///
    /// Resolved policies are persisted and included in the idempotency request
    /// and creation event, just as for explicit work creation.
    pub fn create_subtask(&self, req: CreateSubtaskRequest) -> Result<String> {
        self.create_work_subtask(self.resolve_subtask_request(req))
    }

    /// Completes a profile-relative request with the opened workflow's
    /// completion policy, routing key, and evidence policy.
    pub(crate) fn resolve_subtask_request(
        &self,
        req: CreateSubtaskRequest,
    ) -> CreateWorkSubtaskReq {
        CreateWorkSubtaskReq {
            session_token: req.session_token,
            meta_task_id: req.meta_task_id,
            subtask_id: req.subtask_id,
            title: req.title,
            priority: req.priority,
            completion_policy: self.workflow.completion_policy,
            routing_key: self.workflow.routing_key.clone(),
            evidence_policy: self.workflow.evidence_policy,
            depends_on: req.depends_on,
            idempotency_key: req.idempotency_key,
        }
    }

    /// Creates work with an explicit immutable completion policy and routing key.
    pub fn create_work_subtask(&self, req: CreateWorkSubtaskReq) -> Result<String> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "create_work_subtask",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || create_work_subtask_tx(tx, &req, now),
            )
        });
        self.log_operation(
            "create_work_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |subtask_id| vec![format!("subtask:{subtask_id}")],
        );
        result
    }
}

pub(crate) fn create_work_subtask_tx(
    tx: &Transaction<'_>,
    req: &CreateWorkSubtaskReq,
    now: i64,
) -> Result<String> {
    let subtask_id = insert_work_subtask_tx(
        tx,
        req.session_token.as_str(),
        &req.meta_task_id,
        req.subtask_id.as_ref(),
        &req.title,
        req.priority,
        req.completion_policy,
        &req.routing_key,
        EventType::WorkSubtaskCreated,
        req,
        req.evidence_policy,
        now,
    )?;
    let subtask_id = SubtaskId::parse(subtask_id.as_str())?;
    insert_subtask_dependencies_tx(tx, &subtask_id, &req.depends_on, now)?;
    Ok(subtask_id.to_string())
}

/// Records the declared dependency edges of a freshly created subtask in the
/// same write transaction as its insert, so either everything commits or
/// nothing does.
///
/// A subtask created here has no dependents yet, so no dependency cycle is
/// possible at create time and no cycle machinery is needed: the existing
/// claim-time satisfaction gate in `store::subtask_dependencies_satisfied` is
/// the only place ordering is enforced. Dependencies may live on any meta-task
/// and be in any state that can still satisfy the gate; one that never can is
/// refused, because the new subtask would wait on it for ever.
fn insert_subtask_dependencies_tx(
    tx: &Transaction<'_>,
    subtask_id: &SubtaskId,
    depends_on: &[SubtaskId],
    now: i64,
) -> Result<()> {
    let dependencies = normalize_subtask_dependencies(subtask_id, depends_on)?;
    for dependency in &dependencies {
        if !subtask_exists(tx, dependency.as_str())? {
            return Err(CoveyError::SubtaskDependencyNotFound {
                subtask_id: subtask_id.clone(),
                depends_on_subtask_id: dependency.clone(),
            });
        }
        if let Some(state) = dead_dependency_state(tx, dependency.as_str())? {
            return Err(CoveyError::SubtaskDependencyUnsatisfiable {
                depends_on_subtask_id: dependency.clone(),
                state,
            });
        }
        tx.execute(
            r#"
            INSERT INTO subtask_dependencies (
                subtask_id, depends_on_subtask_id, source_ref, created_at
            ) VALUES (?1, ?2, ?3, ?4)
            "#,
            params![
                subtask_id.as_str(),
                dependency.as_str(),
                DEPENDENCY_SOURCE_REF,
                now,
            ],
        )?;
    }
    Ok(())
}

/// The state of a dependency that can never satisfy the claim gate, when it is
/// one: a `failed` or `abandoned` subtask whose whole repair follow-up chain
/// ended the same way.
///
/// A single follow-up row is not proof the dependency can still progress: that
/// follow-up may itself have been abandoned, and a follow-up of it may exist.
/// The chain is walked to its end, so only a dependency with no follow-up that
/// can still run is refused. Cancelling a meta task abandons its open subtasks,
/// so this also covers work whose meta task was cancelled.
fn dead_dependency_state(tx: &Transaction<'_>, subtask_id: &str) -> Result<Option<SubtaskState>> {
    let state = load_subtask_tx(tx, subtask_id)?.state();
    if !matches!(state, SubtaskState::Failed | SubtaskState::Abandoned) {
        return Ok(None);
    }
    let live_followup_count: i64 = tx.query_row(
        r#"
        WITH RECURSIVE followup_chain(followup_subtask_id) AS (
            SELECT f.followup_subtask_id
            FROM review_followup_subtasks f
            WHERE f.source_subtask_id = ?1
            UNION
            SELECT f.followup_subtask_id
            FROM review_followup_subtasks f
            JOIN followup_chain chain
              ON f.source_subtask_id = chain.followup_subtask_id
        )
        SELECT EXISTS(
            SELECT 1
            FROM followup_chain chain
            JOIN subtasks followup
              ON followup.subtask_id = chain.followup_subtask_id
            WHERE followup.state NOT IN (?2, ?3)
        )
        "#,
        params![
            subtask_id,
            subtask_state_name(SubtaskState::Failed),
            subtask_state_name(SubtaskState::Abandoned),
        ],
        |row| row.get(0),
    )?;
    Ok((live_followup_count == 0).then_some(state))
}

#[allow(clippy::too_many_arguments)]
fn insert_work_subtask_tx<T: Serialize>(
    tx: &Transaction<'_>,
    session_token: &str,
    meta_task_id: &crate::model::MetaTaskId,
    requested_subtask_id: Option<&SubtaskId>,
    title: &crate::model::SubtaskTitle,
    priority: crate::model::SubtaskPriority,
    completion_policy: CompletionPolicy,
    routing_key: &RoutingKey,
    event_type: EventType,
    event_payload: &T,
    evidence_policy: crate::model::EvidencePolicy,
    now: i64,
) -> Result<String> {
    crate::validators::require_role(tx, session_token, &[SessionRole::Orchestrator])?;
    ensure_length("title", title, MAX_TITLE_LEN)?;
    ensure_length("meta_task_id", meta_task_id, MAX_OBJECT_ID_LEN)?;
    ensure_meta_task_exists(tx, meta_task_id.as_str())?;
    ensure_meta_task_is_schedulable(tx, meta_task_id.as_str())?;

    let subtask_id = requested_subtask_id.cloned().unwrap_or_else(|| {
        SubtaskId::parse(crate::model::make_id("subtask")).expect("generated subtask ids are valid")
    });
    ensure_length("subtask_id", &subtask_id, MAX_OBJECT_ID_LEN)?;
    if subtask_exists(tx, &subtask_id)? {
        return Err(CoveyError::DuplicateSubtaskId {
            subtask_id: subtask_id.clone(),
        });
    }

    tx.execute(
        r#"
        INSERT INTO subtasks (
            subtask_id, meta_task_id, title, kind, review_target_subtask_id,
            review_target_artifact_digest, state, current_claim_id, artifact_digest,
            priority, completion_policy, routing_key, evidence_policy, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?9, ?10, ?11, ?12, ?12)
        "#,
        params![
            subtask_id.as_str(),
            meta_task_id.as_str(),
            title.as_str(),
            subtask_kind_name(SubtaskKind::Work),
            Option::<String>::None,
            Option::<String>::None,
            subtask_state_name(SubtaskState::Available),
            priority.get(),
            completion_policy_name(completion_policy),
            routing_key.as_str(),
            evidence_policy.as_ref(),
            now,
        ],
    )?;
    tx.execute(
        "INSERT INTO subtask_fence_counter (subtask_id, next_fence_seq) VALUES (?1, 1)",
        params![subtask_id.as_str()],
    )?;
    append_session_event(
        tx,
        event_type,
        ObjectType::Subtask,
        subtask_id.as_str(),
        session_token,
        event_payload,
        now,
    )?;
    refresh_meta_task_state(tx, meta_task_id.as_str(), now)?;
    Ok(String::from(subtask_id))
}
