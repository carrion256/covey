use std::time::Instant;

use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;

use crate::{
    Covey,
    error::{CoveyError, Result},
    model::{
        AbandonSubtaskReq, ClaimNextReq, ClaimNextRoutedReq, ClaimResult, ClaimState,
        ClaimSubtaskReq, EventType, ObjectType, ReservationState, RetireSubtaskReq, ReviewState,
        RoutingKey, Session, SessionRole, SessionState, StartSubtaskReq, SubtaskKind, SubtaskState,
        claim_state_name, reservation_state_name, review_state_name, session_state_name,
        subtask_state_name,
    },
    queries::load_subtask_tx,
    schema::advance_lease_clock,
    store::{
        append_session_event, expire_claim_if_needed_for_subtask, ordered_claim_candidate,
        refresh_meta_task_state, subtask_dependencies_satisfied,
    },
    validators::{
        MAX_OBJECT_ID_LEN, detach_subtask_claim_and_reservations_tx, ensure_length,
        ensure_meta_task_is_schedulable, ensure_positive_lease_duration, ensure_subtask_transition,
        ensure_transition, held_claim_owner, issue_fence_seq, require_active_session,
        require_current_claim, require_role, require_session_can_claim_kind, subtask_exists,
    },
};

use super::artifact_review::ensure_changes_requested_followup_blocks_tx;

/// The furthest a claim lease may be pushed by renewal.
///
/// Renewals stack extensions on the current deadline, so without a horizon a
/// holder could keep one claim indefinitely and the claim would never come
/// back to its lane.
pub(crate) const MAX_CLAIM_RENEWAL_HORIZON_MS: i64 = 30 * 24 * 60 * 60 * 1000;

pub(super) fn ensure_retirement_dependencies(
    tx: &Transaction<'_>,
    prerequisite: &str,
) -> Result<()> {
    let strands_dependent: bool = tx.query_row(
        &format!(
            "SELECT EXISTS (
                SELECT 1 FROM subtask_dependencies d
                JOIN subtasks s ON s.subtask_id = d.subtask_id
                JOIN subtasks dep ON dep.subtask_id = d.depends_on_subtask_id
                WHERE d.depends_on_subtask_id = ?1
                  AND s.state NOT IN ('applied', 'completed', 'failed', 'abandoned', 'decided')
                  AND NOT ({})
            )",
            crate::store::DEPENDENCY_SATISFIED_SQL,
        ),
        [prerequisite],
        |row| row.get(0),
    )?;
    if strands_dependent {
        return Err(CoveyError::InvalidSubtaskDependency {
            reason: format!(
                "cannot retire prerequisite {prerequisite}: retained work depends on it; keep its title or retire its dependents first"
            ),
        });
    }
    Ok(())
}

impl Covey {
    /// Claims the next available subtask on the opened workflow's route, and
    /// starts it in the same transaction when the request asks for that.
    pub fn claim_next_subtask(&self, req: ClaimNextReq) -> Result<Option<ClaimResult>> {
        let started_at = Instant::now();
        let routing_key = &self.workflow.routing_key;
        let result = self.claim_next_for_route(
            req.session_token.as_str(),
            req.lease_duration_ms,
            routing_key,
            req.meta_task_id.as_ref(),
            "claim_next_subtask",
            &req.idempotency_key,
            &(&req, routing_key),
            &[SessionRole::Executor, SessionRole::Reviewer],
            req.start,
        );
        self.log_operation(
            "claim_next_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |claim| {
                claim
                    .as_ref()
                    .map(|claim| {
                        vec![
                            format!("claim:{}", claim.claim_id),
                            format!("subtask:{}", claim.subtask_id),
                        ]
                    })
                    .unwrap_or_default()
            },
        );
        result
    }

    /// Claims the next subtask from one exact routing lane.
    pub fn claim_next_routed_subtask(
        &self,
        req: ClaimNextRoutedReq,
    ) -> Result<Option<ClaimResult>> {
        let started_at = Instant::now();
        let result = self.claim_next_for_route(
            req.session_token.as_str(),
            req.lease_duration_ms,
            &req.routing_key,
            req.meta_task_id.as_ref(),
            "claim_next_routed_subtask",
            &req.idempotency_key,
            &req,
            &[SessionRole::Executor, SessionRole::Reviewer],
            req.start,
        );
        self.log_operation(
            "claim_next_routed_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |claim| {
                claim
                    .as_ref()
                    .map(|claim| {
                        vec![
                            format!("claim:{}", claim.claim_id),
                            format!("subtask:{}", claim.subtask_id),
                        ]
                    })
                    .unwrap_or_default()
            },
        );
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn claim_next_for_route<Req: Serialize>(
        &self,
        session_token: &str,
        lease_duration_ms: crate::model::LeaseDurationMs,
        routing_key: &RoutingKey,
        meta_task_id: Option<&crate::model::MetaTaskId>,
        operation: &'static str,
        idempotency_key: &crate::model::IdempotencyKey,
        request: &Req,
        allowed_roles: &[SessionRole],
        start: bool,
    ) -> Result<Option<ClaimResult>> {
        self.with_write_tx(|tx, now| {
            let lease_now = advance_lease_clock(tx, now)?;
            crate::store::with_idempotent_mutation(
                tx,
                session_token,
                operation,
                idempotency_key,
                request,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = require_active_session(tx, session_token)?;
                    ensure_positive_lease_duration("lease_duration_ms", lease_duration_ms.get())?;
                    if let Some(active_subtask_id) = session.active_subtask_id().cloned() {
                        return Err(CoveyError::SessionAlreadyHasActiveSubtask {
                            session_token: session.session_token,
                            active_subtask_id,
                        });
                    }
                    if !allowed_roles.contains(&session.role) {
                        return Err(CoveyError::WrongRole {
                            expected: allowed_roles.to_vec(),
                            actual: session.role,
                        });
                    }
                    let (kind, candidate_state) = match session.role {
                        SessionRole::Executor => (SubtaskKind::Work, SubtaskState::Available),
                        SessionRole::Reviewer => (SubtaskKind::Review, SubtaskState::Available),
                        other => {
                            return Err(CoveyError::WrongRole {
                                expected: allowed_roles.to_vec(),
                                actual: other,
                            });
                        }
                    };
                    if session.role == SessionRole::Executor {
                        ensure_changes_requested_followup_blocks_tx(
                            tx,
                            session_token,
                            meta_task_id.map(crate::model::MetaTaskId::as_str),
                            Some(routing_key.as_str()),
                            now,
                        )?;
                    }

                    let Some(subtask_id) = ordered_claim_candidate(
                        tx,
                        kind,
                        candidate_state,
                        routing_key.as_str(),
                        meta_task_id.map(crate::model::MetaTaskId::as_str),
                        now,
                    )?
                    else {
                        return Ok(None);
                    };
                    let claim = match claim_selected_subtask_tx(
                        tx,
                        &session,
                        session_token,
                        &subtask_id,
                        lease_duration_ms,
                        lease_now,
                        now,
                    ) {
                        Ok(claim) => claim,
                        Err(CoveyError::SubtaskAlreadyClaimed { .. }) => return Ok(None),
                        Err(CoveyError::IllegalTransition { to, object, .. })
                            if to == SubtaskState::Claimed.into()
                                && object == ObjectType::Subtask =>
                        {
                            return Ok(None);
                        }
                        Err(err) => return Err(err),
                    };
                    if start {
                        start_claimed_subtask_tx(tx, &session, &claim, idempotency_key, now)?;
                    }
                    Ok(Some(claim))
                },
            )
        })
    }

    /// Claims a specific known subtask, and starts it in the same transaction
    /// when the request asks for that.
    pub fn claim_subtask(&self, req: ClaimSubtaskReq) -> Result<ClaimResult> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            let lease_now = advance_lease_clock(tx, now)?;
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "claim_subtask",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    let session = require_active_session(tx, req.session_token.as_str())?;
                    ensure_positive_lease_duration(
                        "lease_duration_ms",
                        req.lease_duration_ms.get(),
                    )?;
                    if let Some(active_subtask_id) = session.active_subtask_id().cloned() {
                        return Err(CoveyError::SessionAlreadyHasActiveSubtask {
                            session_token: session.session_token,
                            active_subtask_id,
                        });
                    }
                    if !subtask_exists(tx, req.subtask_id.as_str())? {
                        return Err(CoveyError::SubtaskNotFound);
                    }

                    let claim = claim_selected_subtask_tx(
                        tx,
                        &session,
                        req.session_token.as_str(),
                        req.subtask_id.as_str(),
                        req.lease_duration_ms,
                        lease_now,
                        now,
                    )?;
                    if req.start {
                        start_claimed_subtask_tx(tx, &session, &claim, &req.idempotency_key, now)?;
                    }
                    Ok(claim)
                },
            )
        });
        self.log_operation(
            "claim_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |claim| {
                vec![
                    format!("claim:{}", claim.claim_id),
                    format!("subtask:{}", claim.subtask_id),
                ]
            },
        );
        result
    }

    /// Transitions a claimed subtask into active execution.
    pub fn start_subtask(&self, req: StartSubtaskReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "start_subtask",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || start_subtask_tx(tx, &req, now),
            )
        });
        self.log_operation(
            "start_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("claim:{}", req.claim_id)],
        );
        result
    }

    /// Abandons a subtask and releases the current claim.
    ///
    /// A review subtask that is `in_progress` is refused: its parent work
    /// subtask is `review_pending` and would be left waiting on a review round
    /// nobody can finish.
    pub fn abandon_subtask(&self, req: AbandonSubtaskReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "abandon_subtask",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
                    let claim = require_current_claim(
                        tx,
                        req.session_token.as_str(),
                        &req.claim_id,
                        req.fence_seq,
                    )?;
                    let session = require_active_session(tx, req.session_token.as_str())?;
                    let subtask = load_subtask_tx(tx, &claim.subtask_id)?;
                    require_session_can_claim_kind(&session, subtask.kind())?;
                    let abandoning_in_progress_review = subtask.kind() == SubtaskKind::Review
                        && subtask.state() == SubtaskState::InProgress;
                    ensure_transition(
                        subtask.state(),
                        SubtaskState::Abandoned,
                        ObjectType::Subtask,
                        !abandoning_in_progress_review
                            && !matches!(
                                subtask.state(),
                                SubtaskState::Applied
                                    | SubtaskState::Completed
                                    | SubtaskState::Failed
                                    | SubtaskState::Abandoned
                            ),
                    )?;
                    detach_subtask_claim_and_reservations_tx(
                        tx,
                        claim.subtask_id.as_str(),
                        ClaimState::Released,
                        now,
                    )?;
                    let updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND current_claim_id = ?4",
                        params![
                            subtask.subtask_id,
                            subtask_state_name(SubtaskState::Abandoned),
                            now,
                            claim.claim_id
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: subtask.state().into(),
                            to: SubtaskState::Abandoned.into(),
                            object: ObjectType::Subtask,
                        });
                    }
                    refresh_meta_task_state(tx, &subtask.meta_task_id, now)?;
                    append_session_event(
                        tx,
                        EventType::SubtaskAbandoned,
                        ObjectType::Subtask,
                        &subtask.subtask_id,
                        req.session_token.as_str(),
                        &req,
                        now,
                    )?;
                    Ok(())
                },
            )
        });
        self.log_operation(
            "abandon_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("claim:{}", req.claim_id)],
        );
        result
    }

    /// Retires an available subtask that no session holds: it moves to
    /// `abandoned` without a claim.
    ///
    /// This is how an orchestrator removes work that can no longer run, such as
    /// a subtask waiting on a dependency that failed. A subtask in any other
    /// state is refused: held work is abandoned by its owner.
    pub fn retire_subtask(&self, req: RetireSubtaskReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "retire_subtask",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    require_role(
                        tx,
                        req.session_token.as_str(),
                        &[SessionRole::Orchestrator],
                    )?;
                    ensure_length("subtask_id", req.subtask_id.as_str(), MAX_OBJECT_ID_LEN)?;
                    let subtask = load_subtask_tx(tx, req.subtask_id.as_str())?;
                    if subtask.kind() == SubtaskKind::Review {
                        let review_state = load_review_state_tx(tx, subtask.subtask_id.as_str())?;
                        if matches!(
                            review_state,
                            ReviewState::Requested | ReviewState::InProgress
                        ) {
                            return Err(CoveyError::IllegalTransition {
                                from: review_state.into(),
                                to: ReviewState::Decided.into(),
                                object: ObjectType::Review,
                            });
                        }
                    }
                    ensure_transition(
                        subtask.state(),
                        SubtaskState::Abandoned,
                        ObjectType::Subtask,
                        subtask.state() == SubtaskState::Available,
                    )?;
                    let updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, updated_at = ?3 WHERE subtask_id = ?1 AND state = ?4 AND current_claim_id IS NULL",
                        params![
                            subtask.subtask_id,
                            subtask_state_name(SubtaskState::Abandoned),
                            now,
                            subtask_state_name(SubtaskState::Available)
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: subtask.state().into(),
                            to: SubtaskState::Abandoned.into(),
                            object: ObjectType::Subtask,
                        });
                    }
                    ensure_retirement_dependencies(tx, subtask.subtask_id.as_str())?;
                    refresh_meta_task_state(tx, &subtask.meta_task_id, now)?;
                    append_session_event(
                        tx,
                        EventType::SubtaskRetired,
                        ObjectType::Subtask,
                        &subtask.subtask_id,
                        req.session_token.as_str(),
                        &req,
                        now,
                    )?;
                    Ok(())
                },
            )
        });
        self.log_operation(
            "retire_subtask",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("subtask:{}", req.subtask_id)],
        );
        result
    }

    /// Releases a held claim and makes the subtask claimable again when appropriate.
    pub fn release_claim(&self, req: crate::model::ReleaseClaimReq) -> Result<()> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "release_claim",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
                    let claim = require_current_claim(
                        tx,
                        req.session_token.as_str(),
                        &req.claim_id,
                        req.fence_seq,
                    )?;
                    let session = require_active_session(tx, req.session_token.as_str())?;
                    let subtask = load_subtask_tx(tx, &claim.subtask_id)?;
                    require_session_can_claim_kind(&session, subtask.kind())?;
                    detach_subtask_claim_and_reservations_tx(
                        tx,
                        claim.subtask_id.as_str(),
                        ClaimState::Released,
                        now,
                    )?;
                    let next_state = match subtask.state() {
                        SubtaskState::Claimed | SubtaskState::InProgress => SubtaskState::Available,
                        other => other,
                    };
                    let updated = tx.execute(
                        "UPDATE subtasks SET state = ?2, current_claim_id = NULL, updated_at = ?3 WHERE subtask_id = ?1 AND current_claim_id = ?4",
                        params![
                            subtask.subtask_id,
                            subtask_state_name(next_state),
                            now,
                            claim.claim_id
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: subtask.state().into(),
                            to: next_state.into(),
                            object: ObjectType::Subtask,
                        });
                    }
                    append_session_event(
                        tx,
                        EventType::ClaimReleased,
                        ObjectType::Claim,
                        &claim.claim_id,
                        req.session_token.as_str(),
                        &req,
                        now,
                    )?;
                    Ok(())
                },
            )
        });
        self.log_operation(
            "release_claim",
            req.session_token.as_str(),
            started_at,
            &result,
            |_| vec![format!("claim:{}", req.claim_id)],
        );
        result
    }

    /// Renews the lease on a held claim without changing its fence token.
    pub fn renew_claim(&self, req: crate::model::RenewClaimReq) -> Result<ClaimResult> {
        let started_at = Instant::now();
        let result = self.with_write_tx(|tx, now| {
            let lease_now = advance_lease_clock(tx, now)?;
            crate::store::with_idempotent_mutation(
                tx,
                req.session_token.as_str(),
                "renew_claim",
                &req.idempotency_key,
                &req,
                crate::model::TimestampMs::parse(now)?,
                || {
                    ensure_positive_lease_duration("extend_by_ms", req.extend_by_ms.get())?;
                    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
                    let claim = require_current_claim(
                        tx,
                        req.session_token.as_str(),
                        &req.claim_id,
                        req.fence_seq,
                    )?;
                    let renewed_deadline = claim
                        .lease_deadline
                        .get()
                        .max(lease_now)
                        .checked_add(req.extend_by_ms.get())
                        .ok_or_else(|| CoveyError::InvalidLeaseDuration {
                            field: "extend_by_ms".to_owned(),
                            provided: req.extend_by_ms.get(),
                        })?;
                    let horizon_deadline = lease_now
                        .checked_add(MAX_CLAIM_RENEWAL_HORIZON_MS)
                        .ok_or_else(|| CoveyError::InvalidLeaseDuration {
                            field: "claim_renewal_horizon_ms".to_owned(),
                            provided: MAX_CLAIM_RENEWAL_HORIZON_MS,
                        })?;
                    if renewed_deadline > horizon_deadline {
                        return Err(CoveyError::InvalidLeaseDuration {
                            field: "claim_renewal_horizon_ms".to_owned(),
                            provided: req.extend_by_ms.get(),
                        });
                    }
                    let renewed_subtask = load_subtask_tx(tx, claim.subtask_id.as_str())?;
                    if renewed_subtask.kind() == SubtaskKind::Cleanup
                        && let Some((reservation_id, reservation_deadline)) =
                            earliest_active_reservation_deadline(tx, claim.subtask_id.as_str())?
                        && renewed_deadline > reservation_deadline
                    {
                        return Err(CoveyError::InvalidLeaseDuration {
                            field: format!(
                                "extend_by_ms; a cleanup claim's lease ends with its reservation {reservation_id}"
                            ),
                            provided: req.extend_by_ms.get(),
                        });
                    }
                    let updated = tx.execute(
                        "UPDATE claims SET lease_deadline = ?2, lease_duration_ms = ?7, updated_at = ?3 WHERE claim_id = ?1 AND state = ?4 AND owner_session_token = ?5 AND fence_seq = ?6",
                        params![
                            req.claim_id,
                            renewed_deadline,
                            now,
                            claim_state_name(ClaimState::Held),
                            req.session_token.as_str(),
                            req.fence_seq,
                            req.extend_by_ms.get()
                        ],
                    )?;
                    if updated != 1 {
                        return Err(CoveyError::IllegalTransition {
                            from: claim.state().into(),
                            to: claim.state().into(),
                            object: ObjectType::Claim,
                        });
                    }
                    let result = ClaimResult::new(
                        claim.claim_id,
                        claim.subtask_id,
                        claim.fence_seq,
                        crate::model::LeaseDeadlineMs::parse(renewed_deadline)?,
                    );
                    append_session_event(
                        tx,
                        EventType::ClaimRenewed,
                        ObjectType::Claim,
                        &result.claim_id,
                        req.session_token.as_str(),
                        &result,
                        now,
                    )?;
                    Ok(result)
                },
            )
        });
        self.log_operation(
            "renew_claim",
            req.session_token.as_str(),
            started_at,
            &result,
            |claim| vec![format!("claim:{}", claim.claim_id)],
        );
        result
    }
}

/// Moves a claimed subtask into execution and appends `subtask_started`.
fn start_subtask_tx(tx: &Transaction<'_>, req: &StartSubtaskReq, now: i64) -> Result<()> {
    ensure_length("claim_id", &req.claim_id, MAX_OBJECT_ID_LEN)?;
    let claim =
        require_current_claim(tx, req.session_token.as_str(), &req.claim_id, req.fence_seq)?;
    let session = require_active_session(tx, req.session_token.as_str())?;
    let subtask = load_subtask_tx(tx, &claim.subtask_id)?;
    ensure_meta_task_is_schedulable(tx, &subtask.meta_task_id)?;
    require_session_can_claim_kind(&session, subtask.kind())?;
    ensure_subtask_transition(subtask.kind(), subtask.state(), SubtaskState::InProgress)?;
    let updated = tx.execute(
        "UPDATE subtasks SET state = ?2, updated_at = ?3 WHERE subtask_id = ?1 AND state = ?4",
        params![
            subtask.subtask_id,
            subtask_state_name(SubtaskState::InProgress),
            now,
            subtask_state_name(subtask.state())
        ],
    )?;
    if updated != 1 {
        return Err(CoveyError::IllegalTransition {
            from: subtask.state().into(),
            to: SubtaskState::InProgress.into(),
            object: ObjectType::Subtask,
        });
    }
    if subtask.kind() == SubtaskKind::Review {
        let review_state = load_review_state_tx(tx, subtask.subtask_id.as_str())?;
        if review_state != ReviewState::InProgress {
            crate::validators::ensure_review_transition(review_state, ReviewState::InProgress)?;
        }
        let review_updated = tx.execute(
            "UPDATE reviews SET state = ?2, reviewer_session = ?3, updated_at = ?4 WHERE review_subtask_id = ?1",
            params![
                subtask.subtask_id,
                review_state_name(ReviewState::InProgress),
                req.session_token.as_str(),
                now,
            ],
        )?;
        if review_updated != 1 {
            return Err(CoveyError::IllegalTransition {
                from: review_state.into(),
                to: ReviewState::InProgress.into(),
                object: ObjectType::Review,
            });
        }
    }
    append_session_event(
        tx,
        EventType::SubtaskStarted,
        ObjectType::Subtask,
        &subtask.subtask_id,
        req.session_token.as_str(),
        req,
        now,
    )
}

/// Starts the subtask a claim was just issued for, inside the claiming
/// transaction. The `subtask_started` event carries the request a separate
/// start call would have sent, under the claim request's idempotency key.
fn start_claimed_subtask_tx(
    tx: &Transaction<'_>,
    session: &Session,
    claim: &ClaimResult,
    idempotency_key: &crate::model::IdempotencyKey,
    now: i64,
) -> Result<()> {
    start_subtask_tx(
        tx,
        &StartSubtaskReq {
            session_token: session.session_token.clone(),
            claim_id: claim.claim_id.clone(),
            fence_seq: claim.fence_seq,
            idempotency_key: idempotency_key.clone(),
        },
        now,
    )
}

fn claim_selected_subtask_tx(
    tx: &Transaction<'_>,
    session: &Session,
    session_token: &str,
    subtask_id: &str,
    lease_duration_ms: crate::model::LeaseDurationMs,
    lease_now: i64,
    now: i64,
) -> Result<ClaimResult> {
    expire_claim_if_needed_for_subtask(tx, subtask_id, lease_now, now)?;

    let subtask = load_subtask_tx(tx, subtask_id)?;
    ensure_meta_task_is_schedulable(tx, &subtask.meta_task_id)?;
    require_session_can_claim_kind(session, subtask.kind())?;
    if subtask.kind() == SubtaskKind::Work && !subtask_dependencies_satisfied(tx, subtask_id)? {
        return Err(CoveyError::IllegalTransition {
            from: subtask.state().into(),
            to: SubtaskState::Claimed.into(),
            object: ObjectType::Subtask,
        });
    }
    if let Some(held_by) = held_claim_owner(tx, subtask_id)? {
        return Err(CoveyError::SubtaskAlreadyClaimed {
            subtask_id: subtask.subtask_id.clone(),
            held_by,
        });
    }
    ensure_subtask_transition(subtask.kind(), subtask.state(), SubtaskState::Claimed)?;

    let fence_seq = issue_fence_seq(tx, subtask_id)?;
    let claim_id = crate::model::make_id("claim");
    let lease_deadline_ms = lease_now
        .checked_add(lease_duration_ms.get())
        .ok_or_else(|| CoveyError::InvalidLeaseDuration {
            field: "lease_duration_ms".to_owned(),
            provided: lease_duration_ms.get(),
        })?;
    let lease_deadline = crate::model::LeaseDeadlineMs::parse(lease_deadline_ms)?;
    tx.execute(
        r#"
        INSERT INTO claims (
            claim_id, subtask_id, owner_session_token, fence_seq, lease_deadline,
            lease_duration_ms, state, created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?8, ?6, ?7, ?7)
        "#,
        params![
            claim_id,
            subtask_id,
            session_token,
            fence_seq,
            lease_deadline,
            claim_state_name(ClaimState::Held),
            now,
            lease_duration_ms.get()
        ],
    )?;

    let subtask_updated = tx.execute(
        "UPDATE subtasks SET state = ?2, current_claim_id = ?3, artifact_digest = NULL, updated_at = ?4 WHERE subtask_id = ?1 AND state = ?5 AND current_claim_id IS NULL",
        params![
            subtask_id,
            subtask_state_name(SubtaskState::Claimed),
            claim_id,
            now,
            subtask_state_name(subtask.state())
        ],
    )?;
    if subtask_updated != 1 {
        tx.execute("DELETE FROM claims WHERE claim_id = ?1", params![claim_id])?;
        return Err(CoveyError::IllegalTransition {
            from: load_subtask_tx(tx, subtask_id)?.state().into(),
            to: SubtaskState::Claimed.into(),
            object: ObjectType::Subtask,
        });
    }

    let session_updated = tx.execute(
        "UPDATE sessions SET active_subtask_id = ?2, updated_at = ?3 WHERE session_token = ?1 AND active_subtask_id IS NULL AND state = ?4",
        params![
            session_token,
            subtask_id,
            now,
            session_state_name(SessionState::Active)
        ],
    )?;
    if session_updated != 1 {
        let current_session = crate::validators::require_session(tx, session_token)?;
        let active_subtask_id = current_session
            .active_subtask_id()
            .cloned()
            .unwrap_or_else(|| subtask.subtask_id.clone());
        return Err(CoveyError::SessionAlreadyHasActiveSubtask {
            session_token: current_session.session_token,
            active_subtask_id,
        });
    }

    let result = ClaimResult::new(
        crate::model::ClaimId::parse(claim_id)?,
        subtask.subtask_id,
        fence_seq,
        lease_deadline,
    );
    append_session_event(
        tx,
        EventType::SubtaskClaimed,
        ObjectType::Claim,
        &result.claim_id,
        session_token,
        &result,
        now,
    )?;
    Ok(result)
}

/// Loads the review row of a review subtask as a typed state.
fn load_review_state_tx(tx: &Transaction<'_>, review_subtask_id: &str) -> Result<ReviewState> {
    let raw = tx.query_row(
        "SELECT state FROM reviews WHERE review_subtask_id = ?1",
        params![review_subtask_id],
        |row| row.get::<_, String>(0),
    )?;
    match raw.as_str() {
        "requested" => Ok(ReviewState::Requested),
        "in_progress" => Ok(ReviewState::InProgress),
        "decided" => Ok(ReviewState::Decided),
        "superseded" => Ok(ReviewState::Superseded),
        _ => Err(CoveyError::DatabaseError(rusqlite::Error::InvalidQuery)),
    }
}

/// The earliest lease deadline among a subtask's active path reservations,
/// named by reservation, or `None` when the subtask owns none.
fn earliest_active_reservation_deadline(
    tx: &Transaction<'_>,
    owner_subtask_id: &str,
) -> Result<Option<(String, i64)>> {
    tx.query_row(
        r#"
        SELECT reservation_id, lease_deadline
        FROM reservations
        WHERE owner_subtask_id = ?1 AND state = ?2
        ORDER BY lease_deadline ASC, reservation_id ASC
        LIMIT 1
        "#,
        params![
            owner_subtask_id,
            reservation_state_name(ReservationState::Active)
        ],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
    .map_err(Into::into)
}
